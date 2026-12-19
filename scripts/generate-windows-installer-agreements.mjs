import { mkdir, readFile, writeFile } from 'node:fs/promises';

const root = new URL('../', import.meta.url);
const output = new URL('src-tauri/installer/generated/', root);
const sections = [
  ['EULA.md', '简体中文 / Simplified Chinese'],
  ['EULA.en.md', 'English'],
  ['LICENSE', 'GNU General Public License, version 3'],
];

// Use ASCII RTF with signed UTF-16 code units, as required by RTF's \u control.
// Both NSIS and WiX can display the same document without relying on a code page.
function escapeRtf(text) {
  return text.replace(/\r\n?/g, '\n').replace(/[\\{}\n\t\u0080-\uffff]/g, (char) => {
    if (char === '\n') return '\\par\r\n';
    if (char === '\t') return '\\tab ';
    if ('\\{}'.includes(char)) return '\\' + char;
    const unit = char.charCodeAt(0);
    return `\\u${unit > 32767 ? unit - 65536 : unit}?`;
  });
}

const introduction = [
  '继续安装前，请阅读以下启动器用户协议和 GPL-3.0 软件许可证。',
  'Before continuing, read the Launcher EULA and the GPL-3.0 software license below.',
].join('\n\n');

const body = [escapeRtf(introduction)];
for (const [file, heading] of sections) {
  let text = (await readFile(new URL(file, root), 'utf8')).replace(/^\uFEFF/, '');
  if (!text.trim()) throw new Error(`${file} is empty; refusing to bundle an incomplete agreement.`);
  if (file.endsWith('.md')) {
    text = text.replace(/^#{1,6} +/gm, '').replace(/^\[(?:English|简体中文)\]\(EULA(?:\.en)?\.md\)\r?\n\r?\n/m, '')
      .replace(/\[([^\]\r\n]+)\]\((https?:\/\/[^)\r\n]+)\)/g, '$1 ($2)');
  }
  body.push(`\\b ${escapeRtf(heading)}\\b0\\par\r\n${escapeRtf(text)}`);
}

await mkdir(output, { recursive: true });
// Tauri 2.11's WiX bundler checks Path::ends_with(".rtf"), which matches a
// whole path component rather than a filename extension.
await writeFile(new URL('.rtf', output), [
  '{\\rtf1\\ansi\\deff0\\uc1{\\fonttbl{\\f0 Segoe UI;}}\\f0\\fs20',
  body.join('\\par\\par\r\n'),
  '\\par\r\n}\r\n',
].join('\r\n'), 'ascii');
