import { access, copyFile, cp, mkdir, readdir, readFile, rename, stat, writeFile } from 'node:fs/promises'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { createHash } from 'node:crypto'
import path from 'node:path'

const repo = fileURLToPath(new URL('../', import.meta.url))
const source = path.join(repo, 'runtime')
const target = path.join(repo, 'src-tauri', 'runtime-dist')
const npmExec = process.env.npm_execpath
if (process.platform !== 'win32' || process.arch !== 'x64' || process.versions.node !== '26.13.1') {
  throw new Error('Windows x64 runtime packaging requires Node.js 26.13.1')
}
if (!npmExec) throw new Error('Run this command with pnpm runtime:bundle')
await mkdir(target, { recursive:true })
for (const name of ['bridge.mjs', 'plugin-runner.mjs', 'package.json', 'pnpm-lock.yaml']) {
  await copyFile(path.join(source,name),path.join(target,name))
}
await writeFile(path.join(target,'pnpm-workspace.yaml'), 'nodeLinker: hoisted\npackageImportMethod: copy\nallowBuilds:\n  koffi: true\n')
await copyFile(process.execPath, path.join(target,'node.exe'))
const install = spawnSync(process.execPath,[npmExec,'install','--prod','--frozen-lockfile','--strict-peer-dependencies'],{cwd:target,stdio:'inherit'})
if (install.status !== 0) throw new Error('Failed to stage Windows Harness dependencies')
const expected = JSON.parse(await readFile(path.join(source,'package.json'),'utf8'))
for (const [name, version] of Object.entries(expected.dependencies)) {
  const manifest = JSON.parse(await readFile(path.join(target,'node_modules',name,'package.json'),'utf8'))
  if (manifest.version !== version) throw new Error('Unexpected packaged dependency version: ' + name)
}

// The desktop host creates the session directories before starting AppContainer.
// Avoid probing drive-root ancestors when the requested directory already exists.
const jsonl = path.join(target, 'node_modules', '@deepseek-ai', 'dsh-session-persistence-jsonl', 'lib', 'index.js')
const original = 'async function ensureDurableDirectoryWin32(target) {\n\tconst absolute = resolve(target);\n\tconst root = parse(absolute).root;'
const patched = original.replace('\n\tconst root', '\n\tif (await assertDirectory(absolute)) return;\n\tconst root')
const code = await readFile(jsonl, 'utf8')
if (code.split(patched).length !== 2) {
  if (code.split(original).length !== 2) throw new Error('Windows JSONL directory helper no longer matches the pinned package')
  // Replace the staged file rather than modifying a potentially shared pnpm hard link.
  const replacement = `${jsonl}.${process.pid}.tmp`
  await writeFile(replacement, code.replace(original, patched), { flag:'wx' })
  await rename(replacement, jsonl)
}

async function inventory(folder, prefix) {
  const result = {}
  const entries = await readdir(folder,{withFileTypes:true})
  for (const entry of entries.sort((a,b)=>a.name.localeCompare(b.name))) {
    const local=path.join(folder,entry.name)
    const relative=prefix + entry.name
    if (entry.isDirectory()) Object.assign(result, await inventory(local,relative+'/'))
    else if (entry.isFile()) {
      // The isolated runtime uses inherited ACLs. Existing hoisted files can still
      // share a package-store hard link even with copy mode enabled.
      if ((await stat(local)).nlink > 1) {
        const replacement = `${local}.${process.pid}.copy`
        await copyFile(local, replacement)
        await rename(replacement, local)
      }
      result[relative]=createHash('sha256').update(await readFile(local)).digest('hex')
    }
    else if (entry.isSymbolicLink()) throw new Error('Runtime resource is a symbolic link: ' + relative)
  }
  return result
}
const files = await inventory(path.join(target,'node_modules'),'node_modules/')
for (const name of ['node.exe','bridge.mjs','plugin-runner.mjs','package.json']) files[name]=createHash('sha256').update(await readFile(path.join(target,name))).digest('hex')

const extensions = path.join(target,'extensions')
await mkdir(extensions,{recursive:true})
for (const name of ['host.mjs','market.mjs','desktop.mjs','plugins.mjs','package.json','pnpm-lock.yaml']) {
  await copyFile(path.join(source,'extensions',name),path.join(extensions,name))
}
const extensionSettings = await readFile(path.join(source,'extensions','pnpm-workspace.yaml'),'utf8')
await writeFile(path.join(extensions,'pnpm-workspace.yaml'), 'nodeLinker: hoisted\npackageImportMethod: copy\n'+extensionSettings)
const extensionInstall = spawnSync(process.execPath,[npmExec,'install','--prod','--frozen-lockfile','--strict-peer-dependencies'],{cwd:extensions,stdio:'inherit'})
if (extensionInstall.status !== 0) throw new Error('Failed to stage DSH extension dependencies')

const nativeSource = path.join(repo,'src-tauri','target','dsh-cua-upstream')
const nativeProject = path.join(nativeSource,'packages','experimental','cua-windows','native','entry','CuaWindows.csproj')
const nativeOutput = path.join(repo,'src-tauri','target','dsh-cua-publish')
const commit = '841f76d3c51966375ebed9b25512ebce4ac02079'
const git = args => spawnSync('git',args,{encoding:'utf8',windowsHide:true})
if (!(await access(nativeProject).then(()=>true,()=>false))) {
  const fetched = git(['clone','--depth','1','--branch','dsh-v0.2.3-alpha.3','https://github.com/deepseek-ai/deepseek-harness',nativeSource])
  if (fetched.status !== 0) throw new Error('Failed to obtain official Windows CUA source: '+fetched.stderr)
}
const revision = git(['-C',nativeSource,'rev-parse','HEAD'])
if (revision.status !== 0 || revision.stdout.trim() !== commit) throw new Error('Unexpected Windows CUA source revision')
const nativeBuild = spawnSync('dotnet',['publish',nativeProject,'-c','Release','-r','win-x64','--self-contained','true','-o',nativeOutput,'-p:EnableWindowsTargeting=true'],{stdio:'inherit'})
if (nativeBuild.status !== 0) throw new Error('Failed to build the official Windows Computer Use helper')
await cp(nativeOutput,path.join(extensions,'native'),{recursive:true})
Object.assign(files,await inventory(extensions,'extensions/'))
await writeFile(path.join(target,'inventory.json'),JSON.stringify(files))
