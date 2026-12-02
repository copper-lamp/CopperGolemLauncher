import { execFileSync } from 'node:child_process';
const CURL = 'C:/Windows/System32/curl.exe';
const REPO = 'copper-lamp/cgl-pack-workshop';
const token = execFileSync('C:/Program Files/Git/cmd/git.exe', ['-c','credential.helper=','-c','credential.helper=manager','credential','fill'], { input: 'protocol=https\nhost=github.com\n\n', encoding: 'utf8', env: { ...process.env, GIT_TERMINAL_PROMPT: '0' } }).split('\n').find(l => l.startsWith('password='))?.slice(9).trim();
function curl(args, body) {
  const input = 'header = "Authorization: Bearer ' + token + '"\n' + (body ? 'header = "Content-Type: application/json"\ndata = ' + JSON.stringify(JSON.stringify(body)) + '\n' : '');
  return execFileSync(CURL, ['--config','-','--max-time','60','-sS','--ssl-revoke-best-effort', ...args], { input, encoding: 'utf8', maxBuffer: 20 * 1024 * 1024 });
}
const api = path => JSON.parse(curl(['https://api.github.com' + path]));
const sleep = ms => new Promise(r => setTimeout(r, ms));
for (let i = 0; i < 150; i++) {
  const runs = api('/repos/' + REPO + '/actions/workflows/bepack-ci-distribution.yml/runs?per_page=1');
  const run = runs.workflow_runs?.[0];
  if (run && run.status === 'completed') {
    if (run.conclusion !== 'success') { console.log(JSON.stringify({ ok: false, conclusion: run.conclusion, url: run.html_url })); break; }
    const artifacts = api('/repos/' + REPO + '/actions/runs/' + run.id + '/artifacts');
    const artifact = artifacts.artifacts?.find(a => a.name === 'bepack-ci-distribution-candidate');
    if (!artifact) { console.log(JSON.stringify({ ok: false, error: 'artifact missing' })); break; }
    execFileSync(CURL, ['--config','-','--max-time','120','-sSL','--ssl-revoke-best-effort','-o','D:/tmp/builder-artifact.zip','https://api.github.com/repos/' + REPO + '/actions/artifacts/' + artifact.id + '/zip'], { input: 'header = "Authorization: Bearer ' + token + '"\n' });
    console.log(JSON.stringify({ ok: true, run: run.id, head_sha: run.head_sha, zip: 'D:/tmp/builder-artifact.zip' }));
    break;
  }
  await sleep(15000);
}
