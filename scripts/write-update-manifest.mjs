import { copyFile, readFile, readdir, writeFile } from 'node:fs/promises'
import { join } from 'node:path'

const [directory, repository, tag] = process.argv.slice(2)
const { version } = JSON.parse(await readFile(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'))
if (!directory || !/^[\w.-]+\/[\w.-]+$/.test(repository ?? '') || tag !== 'v' + version) {
  throw new Error('需要 NSIS 输出目录、GitHub 仓库和与应用版本匹配的发行标签')
}

const files = await readdir(directory)
const installers = files.filter(name=>name.endsWith('_x64-setup.exe') && name.includes('_' + version + '_'))
if (installers.length !== 1 || !files.includes(installers[0] + '.sig')) {
  throw new Error('未找到当前版本唯一的 x64 NSIS 安装包及签名')
}
const [installer] = installers
const signature = (await readFile(join(directory, installer + '.sig'), 'utf8')).trim()
const trustedComment = Buffer.from(signature, 'base64').toString('utf8').split(/\r?\n/)
  .find(line=>line.startsWith('trusted comment:'))
if (!trustedComment?.split('\t').includes('version:' + version)) {
  throw new Error('安装包签名未绑定当前应用版本')
}
const assetName = `scene-workbench-${version}-windows-x64-setup.exe`
await copyFile(join(directory, installer), join(directory, assetName))
await copyFile(join(directory, installer + '.sig'), join(directory, assetName + '.sig'))
const url = `https://github.com/${repository}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(assetName)}`
const manifest = {version, platforms:{'windows-x86_64':{url, signature}}}
await writeFile(join(directory, 'latest.json'), JSON.stringify(manifest, null, 2) + '\n')
console.log(assetName)
