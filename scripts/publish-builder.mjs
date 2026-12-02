import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
const CURL = 'C:/Windows/System32/curl.exe';
const TEMPLATE = 'BedrockMod/bepack-template';
const token = execFileSync('C:/Program Files/Git/cmd/git.exe', ['-c','credential.helper=','-c','credential.helper=manager','credential','fill'], { input: 'protocol=https\nhost=github.com\n\n', encoding: 'utf8', env: { ...process.env, GIT_TERMINAL_PROMPT: '0' } }).split('\n').find(l => l.startsWith('password='))?.slice(9).trim();
function curl(args, input) {
  return execFileSync(CURL, ['--config','-','--max-time','120','-sS','--ssl-revoke-best-effort', ...args], { input: input ?? 'header = "Authorization: Bearer ' + token + '"\n', encoding: typeof input === 'string' || input === undefined ? 'utf8' : 'buffer', maxBuffer: 60 * 1024 * 1024 });
}
const json = (method, path, body) => JSON.parse(curl(['-X', method, 'https://api.github.com' + path], 'header = "Authorization: Bearer ' + token + '"\nheader = "Content-Type: application/json"\ndata = ' + JSON.stringify(JSON.stringify(body)) + '\n'));
// 1. 解包产物
execFileSync('powershell.exe', ['-NoProfile', '-Command', "Remove-Item -Recurse -Force D:/tmp/builder-artifact -ErrorAction SilentlyContinue; Expand-Archive -Force D:/tmp/builder-artifact.zip D:/tmp/builder-artifact"]);
const binary = 'D:/tmp/builder-artifact/bepack-ci-linux-x86_64';
const bytes = readFileSync(binary);
const sha256 = createHash('sha256').update(bytes).digest('hex');
const commit = readFileSync('D:/tmp/builder-artifact/source-commit.txt', 'utf8').trim();
const tag = 'bepack-ci-' + commit.slice(0, 7);
// 2. 发布版本
let release;
try {
  release = json('GET', '/repos/' + TEMPLATE + '/releases/tags/' + tag);
} catch {}
if (!release || !release.id) {
  release = json('POST', '/repos/' + TEMPLATE + '/releases', {
    tag_name: tag, name: tag, target_commitish: 'v2',
    body: 'BePack CI build.\n\n- manifest capabilities (raytraced, piston, custom UI) are accepted for every pack type\n- root README/README.<locale>/LICENSE are part of managed releases',
  });
}
console.log(JSON.stringify({ tag, sha256, release: release.id }));
// 3. 上传资产（同名先删）
const assets = json('GET', '/repos/' + TEMPLATE + '/releases/' + release.id + '/assets');
for (const asset of assets) {
  if (asset.name === 'bepack-ci-linux-x86_64') curl(['-X', 'DELETE', 'https://api.github.com/repos/' + TEMPLATE + '/releases/assets/' + asset.id]);
}
writeFileSync('D:/tmp/builder-upload.bin', bytes);
curl(['-X', 'POST', '--data-binary', '@D:/tmp/builder-upload.bin', 'https://uploads.github.com/repos/' + TEMPLATE + '/releases/' + release.id + '/assets?name=bepack-ci-linux-x86_64']);
// 4. 更新模板 pin（v2 分支）
const pin = json('GET', '/repos/' + TEMPLATE + '/contents/.github/bepack-ci.json?ref=v2');
const next = JSON.stringify({ tag, sha256 }, null, 2) + '\n';
json('PUT', '/repos/' + TEMPLATE + '/contents/.github/bepack-ci.json', {
  message: 'chore: pin the verified BePack CI build ' + tag,
  content: Buffer.from(next, 'utf8').toString('base64'),
  sha: pin.sha, branch: 'v2',
});
console.log(JSON.stringify({ pin: 'updated', tag, sha256 }));
