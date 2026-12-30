use super::{
    identity, read_state, resolve,
    source::{GitRef, PackageSource},
    workspace, Cancel, Engine, Environment, LipError, Sink, State, CLIENT_LOADER_ID,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateChange {
    pub id: String,
    pub variant: String,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub explicit: bool,
    pub requested: bool,
}

/// Opaque, single-use snapshot. Applying it never resolves tags a second time.
pub struct PreparedUpdate {
    workspace: PathBuf,
    environment: Environment,
    state: State,
    plan: resolve::Plan,
    changes: Vec<UpdateChange>,
    disabled: Vec<String>,
}

impl PreparedUpdate {
    /// External commands are not reversible through the file journal.
    pub fn has_hooks(&self) -> bool {
        self.plan.installs.iter().any(|i| {
            !i.entry.hooks.pre_install.is_empty() || !i.entry.hooks.post_install.is_empty()
        }) || self.plan.removals.iter().any(|p| {
            p.manifest
                .entry(&p.variant, &self.environment)
                .is_some_and(|e| {
                    !e.hooks.pre_uninstall.is_empty() || !e.hooks.post_uninstall.is_empty()
                })
        })
    }

    pub fn disabled_folders(&self) -> &[String] {
        &self.disabled
    }

    pub fn changes(&self) -> &[UpdateChange] {
        &self.changes
    }
}

type Targets = BTreeMap<String, PackageSource>;

fn targets(state: &State, packages: &[String]) -> Result<Targets, LipError> {
    if packages.is_empty() {
        return Err(LipError::InvalidReference("empty update".into()));
    }
    let mut targets = Targets::new();
    for raw in packages {
        let source = PackageSource::parse(raw)?;
        let Some(GitRef::Version(version)) = &source.reference else {
            return Err(LipError::InvalidReference(raw.clone()));
        };
        let id = format!("github.com/{}", source.identity());
        if id.eq_ignore_ascii_case(CLIENT_LOADER_ID) {
            return Err(LipError::Conflict("lip_update_loader_change".into()));
        }
        let current = state
            .find(&id, &source.variant)
            .ok_or_else(|| LipError::PackageNotFound(raw.clone()))?;
        let key = identity(&id, &source.variant).to_ascii_lowercase();
        if !current.explicit
            || version.cmp_precedence(&current.manifest.version()?).is_le()
            || targets.insert(key, source).is_some()
        {
            return Err(LipError::Conflict(format!(
                "not a unique explicit upgrade: {raw}"
            )));
        }
    }
    Ok(targets)
}

fn preview(
    state: &State,
    plan: &resolve::Plan,
    targets: &Targets,
    environment: &Environment,
) -> Result<Vec<UpdateChange>, LipError> {
    let mut changes = Vec::new();
    for item in &plan.installs {
        let id = &item.package.file.id;
        let old = state.find(id, &item.variant);
        let target = targets.get(&item.identity.to_ascii_lowercase());
        if id.eq_ignore_ascii_case(CLIENT_LOADER_ID) {
            return Err(LipError::Conflict("lip_update_loader_change".into()));
        }
        let version = item.package.file.version()?;
        if item.explicit != target.is_some()
            || old.is_some_and(|p| p.explicit != item.explicit)
            || target.is_some_and(|s| s.reference != Some(GitRef::Version(version.clone())))
            || item
                .package
                .file
                .entry_with_variant(&item.variant, environment)
                .is_none_or(|(v, _)| v != item.variant)
        {
            return Err(LipError::Conflict(format!(
                "unexpected update: {}",
                item.identity
            )));
        }
        changes.push(UpdateChange {
            id: id.clone(),
            variant: item.variant.clone(),
            from_version: old.map(|p| p.manifest.version.clone()),
            to_version: Some(item.package.file.version.clone()),
            explicit: item.explicit,
            requested: target.is_some(),
        });
    }
    if changes.iter().filter(|c| c.requested).count() != targets.len() {
        return Err(LipError::Conflict("incomplete update".into()));
    }
    for p in &plan.removals {
        if p.manifest.id.eq_ignore_ascii_case(CLIENT_LOADER_ID) {
            return Err(LipError::Conflict("lip_update_loader_change".into()));
        }
        let key = identity(&p.manifest.id, &p.variant);
        if plan
            .installs
            .iter()
            .any(|i| i.identity.eq_ignore_ascii_case(&key))
        {
            continue;
        }
        if p.explicit {
            return Err(LipError::Conflict(format!("cannot remove {key}")));
        }
        changes.push(UpdateChange {
            id: p.manifest.id.clone(),
            variant: p.variant.clone(),
            from_version: Some(p.manifest.version.clone()),
            to_version: None,
            explicit: false,
            requested: false,
        });
    }
    Ok(changes)
}

impl Engine {
    pub async fn prepare_update(
        &self,
        workspace: &Path,
        packages: &[String],
        sink: &Sink,
        cancel: &Cancel,
    ) -> Result<PreparedUpdate, LipError> {
        cancel.check()?;
        if workspace::has_pending(workspace) {
            return Err(LipError::Conflict("lip_update_recovery_required".into()));
        }
        let state = read_state(workspace)?;
        if state.side != self.environment.side || state.platform != self.environment.platform {
            return Err(LipError::Conflict("update environment mismatch".into()));
        }
        let targets = targets(&state, packages)?;
        let requests: Vec<_> = targets.values().cloned().collect();
        let plan = resolve::plan_update(
            &self.remote,
            &self.environment,
            &state,
            &requests,
            cancel,
            sink,
        )
        .await?;
        let changes = preview(&state, &plan, &targets, &self.environment)?;
        let disabled = disabled_folders(workspace, &plan);
        Ok(PreparedUpdate {
            disabled,
            workspace: workspace.canonicalize()?,
            environment: self.environment.clone(),
            state,
            plan,
            changes,
        })
    }

    pub async fn apply_update(
        &self,
        workspace: &Path,
        prepared: PreparedUpdate,
        sink: &Sink,
        cancel: &Cancel,
    ) -> Result<State, LipError> {
        self.apply_update_guarded(workspace, prepared, sink, cancel, || Ok(()))
            .await
    }

    pub async fn apply_update_guarded(
        &self,
        workspace: &Path,
        prepared: PreparedUpdate,
        sink: &Sink,
        cancel: &Cancel,
        guard: impl FnOnce() -> Result<(), LipError>,
    ) -> Result<State, LipError> {
        let PreparedUpdate {
            workspace: expected,
            environment,
            state,
            plan,
            disabled,
            ..
        } = prepared;
        workspace::Applier {
            workspace,
            environment: &self.environment,
            client: &self.remote,
            sink,
            cancel,
        }
        .apply_guarded(plan, &state, Some(disabled), || {
            if workspace.canonicalize()? != expected || environment != self.environment {
                return Err(LipError::Conflict("lip_update_stale".into()));
            }
            guard()
        })
        .await
    }
}

pub(super) fn disabled_folders(workspace: &Path, plan: &resolve::Plan) -> Vec<String> {
    let mut folders: Vec<_> = plan
        .removals
        .iter()
        .flat_map(|p| &p.files)
        .filter(|path| {
            workspace::is_mod_manifest(path) && workspace.join(format!("{path}.close")).is_file()
        })
        .filter_map(|path| path.rsplit_once('/').map(|(folder, _)| folder.to_owned()))
        .collect();
    folders.sort();
    folders.dedup();
    folders
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::lip_engine::{
        manifest::parse_package_file, write_state_atomic, InstalledPackage,
    };

    fn sample() -> State {
        let (manifest, _) = parse_package_file(
            r#"
format = 4
id = "github.com/example/mod"
version = "1.0.0"
[[variants.client]]
side = "client"
platform = "win-x64"
"#,
        )
        .unwrap();
        let mut state = State::empty("client", "win-x64");
        state.packages.push(InstalledPackage {
            manifest,
            variant: "client".into(),
            explicit: true,
            source_ref: "github.com/example/mod#client".into(),
            commit: None,
            files: vec![],
        });
        state
    }

    #[test]
    fn exact_updates_reject_uninstalled_variants_implicit_loader_and_non_upgrades() {
        let mut state = sample();
        let target = "github.com/example/mod#client@1.0.1".to_owned();
        assert!(targets(&state, &[target.clone()]).is_ok());
        assert!(targets(&state, &[target.clone(), target.clone()]).is_err());
        for raw in [
            "github.com/example/mod@1.0.1",
            "github.com/example/mod#client",
            "github.com/example/mod#client@1.0.0",
            "github.com/example/mod#client@0.9.9",
        ] {
            assert!(targets(&state, &[raw.into()]).is_err());
        }
        state.packages[0].explicit = false;
        assert!(targets(&state, &[target]).is_err());
        assert!(matches!(
            targets(&state, &[format!("{CLIENT_LOADER_ID}#client@2.0.0")]),
            Err(LipError::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn grouped_preview_reports_replacements_and_implicit_removals_without_writes() {
        let root = tempfile::tempdir().unwrap();
        let mut state = sample();
        let mut dependency = state.packages[0].clone();
        dependency.manifest.id = "github.com/example/unused".into();
        dependency.explicit = false;
        state.packages.push(dependency);
        let mut plan = resolve::Plan {
            installs: vec![],
            removals: state.packages.clone(),
            kept: vec![],
        };
        let env = Environment::new("client", "win-x64");
        let client =
            super::super::remote::RemoteClient::new(root.path().join("cache"), None).unwrap();
        let mut refs = vec![];
        for name in ["mod", "second"] {
            let mut p = state.packages[0].clone();
            p.manifest.id = format!("github.com/example/{name}");
            if name == "second" {
                state.packages.push(p.clone());
                plan.removals.push(p.clone());
            }
            let source = root.path().join(name);
            std::fs::create_dir(&source).unwrap();
            std::fs::write(source.join("lip.toml"), format!(
                "format = 4\nid = {:?}\nversion = \"1.1.0\"\n[[variants.client]]\nside = \"client\"\nplatform = \"win-x64\"\n", p.manifest.id
            )).unwrap();
            let request = PackageSource::parse(&format!("{}#client", source.display())).unwrap();
            let package = client
                .fetch_package(&request, &env, &Cancel::new(), None)
                .await
                .unwrap();
            let entry = package.file.entry("client", &env).unwrap().clone();
            let key = identity(&p.manifest.id, "client");
            refs.push(format!("{key}@1.1.0"));
            plan.installs.push(resolve::InstallItem {
                identity: key,
                variant: "client".into(),
                source: request,
                package,
                entry,
                explicit: true,
                replaces: true,
            });
        }
        let before = state.clone();
        let changes = preview(&state, &plan, &targets(&state, &refs).unwrap(), &env).unwrap();
        assert_eq!(changes.len(), 3);
        assert_eq!(changes.iter().filter(|c| c.requested).count(), 2);
        assert!(changes
            .iter()
            .any(|c| !c.explicit && c.to_version.is_none()));
        assert_eq!(state, before);
        assert!(!root.path().join(".lip").exists());
    }

    #[tokio::test]
    async fn preview_does_not_recover_interrupted_install() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let engine =
            Engine::new(Environment::new("client", "win-x64"), path.join("cache")).unwrap();
        write_state_atomic(path, &sample()).unwrap();
        let journal = path.join(".lip/journal");
        std::fs::write(&journal, b"incomplete").unwrap();
        let result = engine
            .prepare_update(path, &[], &Sink::noop(), &Cancel::new())
            .await;
        assert!(
            matches!(result, Err(LipError::Conflict(ref code)) if code == "lip_update_recovery_required")
        );
        assert!(journal.is_file());
        assert_eq!(read_state(path).unwrap(), sample());
    }

    #[tokio::test]
    async fn guarded_update_rechecks_after_lock_before_journal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let state = sample();
        write_state_atomic(path, &state).unwrap();
        let engine =
            Engine::new(Environment::new("client", "win-x64"), path.join("cache")).unwrap();
        let prepared = || PreparedUpdate {
            workspace: path.canonicalize().unwrap(),
            environment: engine.environment.clone(),
            state: state.clone(),
            plan: resolve::Plan {
                installs: vec![],
                removals: vec![],
                kept: vec![],
            },
            changes: vec![],
            disabled: vec![],
        };
        let sink = Sink::noop();
        let cancel = Cancel::new();
        let denied = engine
            .apply_update_guarded(path, prepared(), &sink, &cancel, || {
                assert!(matches!(
                    super::super::acquire_workspace_lock(path),
                    Err(LipError::WorkspaceLocked)
                ));
                Err(LipError::Cancelled)
            })
            .await;
        assert!(matches!(denied, Err(LipError::Cancelled)));
        let mut changed = state.clone();
        changed.packages[0].files.push("mods/test/file.dll".into());
        write_state_atomic(path, &changed).unwrap();
        assert!(
            matches!(engine.apply_update(path, prepared(), &sink, &cancel).await, Err(LipError::Conflict(ref reason)) if reason == "lip_update_stale")
        );
        assert_eq!(read_state(path).unwrap(), changed);
        assert!(!workspace::has_pending(path));
    }
}
