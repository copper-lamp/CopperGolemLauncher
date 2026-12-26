import { readFile, readdir } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

const root = new URL('../', import.meta.url);
const read = (file) => readFile(new URL(file, root), 'utf8');
async function walk(dir, extension) {
  const entries = await readdir(fileURLToPath(new URL(dir, root)), { withFileTypes: true });
  return (await Promise.all(entries.sort((a, b) => a.name.localeCompare(b.name)).map((entry) =>
    entry.isDirectory() ? walk(dir + entry.name + '/', extension)
      : extension.test(entry.name) ? [dir + entry.name] : []))).flat();
}
const rust = new Map(await Promise.all((await walk('src-tauri/src/', /\.rs$/)).map(async (file) => [file, await read(file)])));
const frontend = await walk('frontend/src/', /\.(ts|vue)$/);
const lib = rust.get('src-tauri/src/lib.rs');
const handler = lib.match(/generate_handler!\[([\s\S]*?)^\s*\]\)/m);
if (!handler) throw new Error('Tauri command registry not found');
const commands = new Set([...handler[1].matchAll(/commands::(?:\w+::)+(\w+)/g)].map((m) => m[1]));
// Crate-local commands must be both declared as Tauri commands and registered.
for (const [, name] of handler[1].matchAll(/^\s*(\w+)\s*,\s*$/gm)) {
  if (new RegExp('#\\[tauri::command\\]\\s*(?:pub\\s+)?(?:async\\s+)?fn\\s+' + name + '\\b').test(lib)) commands.add(name);
}
if (!commands.size) throw new Error('Empty Tauri command registry');

const events = new Set();
for (const [file, text] of rust) {
  for (const m of text.matchAll(/\.(publish|emit)\s*\(\s*"([a-z][\w./:-]+)"/g)) {
    events.add(m[1] === 'publish' ? m[2].replaceAll('.', '-') : m[2]);
  }
  // Targeted WebView events take a destination before the event name.
  for (const m of text.matchAll(/\.emit_to\s*\(\s*[^,;()]+,\s*"([a-z][\w./:-]+)"/g)) events.add(m[1]);
  // Some emitters use a named event constant; do not accept unrelated string constants.
  for (const m of text.matchAll(/\bconst\s+(EVENT|[A-Z_]\w*EVENT\w*)\s*:\s*&str\s*=\s*"([a-z][\w./:-]+)"/g)) {
    if (new RegExp('\\.(?:publish|emit)\\s*\\(\\s*' + m[1] + '\\b').test(text)) {
      events.add(m[2].replaceAll('.', '-'));
    }
  }
  if (file.endsWith('/storage_scan.rs')) {
    for (const m of text.matchAll(/\bpublish\s*\(\s*events\s*,\s*"([a-z][\w./:-]+)"/g)) {
      events.add(m[1].replaceAll('.', '-'));
    }
  }
}
const errors = [];
let callSites = 0;
let eventSites = 0;
for (const file of frontend) {
  const text = await read(file);
  // Only literal call sites are in scope. Dynamic plugin and framework APIs are not inferred.
  for (const match of text.matchAll(/\b(call|invoke|listen)(?:\s*<[^\n;]*?>)?\s*\(\s*['"]([\w:/.-]+)['"]/g)) {
    const [, operation, name] = match;
    const listening = operation === 'listen';
    if (listening) eventSites++; else callSites++;
    if (!(listening ? events : commands).has(name)) {
      const line = text.slice(0, match.index).split('\n').length;
      errors.push(file + ':' + line + ': ' + operation + ' has no matching Rust contract: ' + name);
    }
  }
}

// Track production paths only. Rust grouped imports are recognized here in addition
// to plain paths. This is a lexical guard, not a replacement for Cargo/rustc.
const edges = {};
const ordered = (obj) => Object.fromEntries(Object.entries(obj).sort(([a], [b]) => a.localeCompare(b)));
for (const [file, text] of rust) {
  const area = file.match(/^src-tauri\/src\/(modules\/\w+|services|registry)\//)?.[1];
  if (!area || file.endsWith('/game_download/uwp_live.rs')) continue; // Entire module is cfg(test).
  const own = area.startsWith('modules/') ? area.split('/')[1] : '';
  const production = text.split(/^\s*#\[cfg\(test\)\]\s*\r?\n\s*mod\s+\w+/m)[0].replace(/^\s*\/\/.*$/gm, '');
  const refs = [...production.matchAll(/\bcrate\s*::\s*modules\s*::\s*((?:\w+\s*::\s*)*\w+)/g)]
    .map((m) => m[1].split(/\s*::\s*/));
  // Parse grouped imports to the leaf rather than exempting an entire domain.
  for (const m of production.matchAll(/\buse\s+crate\s*::\s*(\{[^;]*\}|modules\s*::\s*\{[^;]*\})\s*;/g)) {
    const tokens = m[1].match(/\w+|::|[{},*]/g) ?? [];
    let pos = 0;
    function visit(path) {
      if (tokens[pos] === '{') {
        pos++;
        while (pos < tokens.length && tokens[pos] !== '}') {
          visit(path);
          if (tokens[pos] !== ',') break;
          pos++;
        }
        if (tokens[pos] === '}') pos++;
        return;
      }
      const name = tokens[pos++];
      if (tokens[pos] === '::') {
        pos++;
        visit([...path, name]);
      } else {
        if (path[0] === 'modules') refs.push([...path.slice(1), name]);
        if (tokens[pos] === 'as') pos += 2;
      }
    }
    visit([]);
  }
  for (const [ref, entry] of refs) {
    if (!ref || ref === 'self' || ref === own) continue;
    // Composite install workflows may use these public module ports, not their internals.
    if (own === 'bepack' && ((ref === 'game_download' && entry === 'install_api') ||
        (ref === 'content_download' && entry === 'pack_source'))) continue;
    const key = file + ' -> ' + ref;
    edges[key] = (edges[key] ?? 0) + 1;
  }
}
if (process.argv.includes('--print-dependency-baseline')) {
  console.log(JSON.stringify(ordered(edges), null, 2));
} else {
  const baseline = JSON.parse(await read('scripts/launcher-dependency-baseline.json'));
  for (const [path, count] of Object.entries(ordered(edges))) {
    if (count > (baseline[path] ?? 0)) errors.push('New cross-domain references: ' + path + ' (' + count + ' > ' + (baseline[path] ?? 0) + ')');
  }
  for (const [path, count] of Object.entries(baseline)) {
    if ((edges[path] ?? 0) < count) errors.push('Remove obsolete allowance: ' + path + ' (' + count + ' -> ' + (edges[path] ?? 0) + ')');
  }
  if (errors.length) {
    console.error(errors.join('\n'));
    process.exitCode = 1;
  } else {
    console.log('Launcher contracts: ' + callSites + ' literal IPC calls, ' + eventSites + ' literal subscriptions, ' + Object.keys(edges).length + ' existing dependency exceptions.');
  }
}
