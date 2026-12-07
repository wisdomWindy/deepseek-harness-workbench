import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'

const { WORKBENCH_UPDATE_PUBKEY, TAURI_SIGNING_PRIVATE_KEY, npm_execpath, GITHUB_REF_TYPE, GITHUB_REF_NAME } = process.env
const endpointValue = process.env.WORKBENCH_UPDATE_ENDPOINT ||
  'https://github.com/wisdomWindy/deepseek-harness-workbench/releases/latest/download/latest.json'
if (!WORKBENCH_UPDATE_PUBKEY?.trim() || !TAURI_SIGNING_PRIVATE_KEY || !npm_execpath) {
  throw new Error('在发行环境中配置 WORKBENCH_UPDATE_PUBKEY 和 TAURI_SIGNING_PRIVATE_KEY')
}
const { version } = JSON.parse(readFileSync(new URL('../src-tauri/tauri.conf.json', import.meta.url), 'utf8'))
if (GITHUB_REF_TYPE === 'tag' && GITHUB_REF_NAME !== 'v' + version) {
  throw new Error('发行标签必须与 tauri.conf.json 中的版本一致')
}
const endpoint = new URL(endpointValue)
if (endpoint.protocol !== 'https:' || endpoint.username || endpoint.password) throw new Error('更新通道需要 HTTPS 地址')
const config = JSON.stringify({
  bundle: { createUpdaterArtifacts:true },
  plugins: { updater: { endpoints:[endpoint.href], pubkey:WORKBENCH_UPDATE_PUBKEY.trim(), requireSignedVersion:true } }
})
const result = spawnSync(process.execPath,[npm_execpath,'tauri','build','--bundles','nsis','--config',config],{
  stdio:'inherit',
  env:{ ...process.env, WORKBENCH_UPDATE_ENDPOINT:endpoint.href },
})
if (result.error) throw result.error
process.exitCode=result.status ?? 1
