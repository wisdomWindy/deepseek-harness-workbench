import { spawnSync } from 'node:child_process'

const { WORKBENCH_UPDATE_ENDPOINT, WORKBENCH_UPDATE_PUBKEY, TAURI_SIGNING_PRIVATE_KEY, npm_execpath } = process.env
if (!WORKBENCH_UPDATE_ENDPOINT || !WORKBENCH_UPDATE_PUBKEY?.trim() || !TAURI_SIGNING_PRIVATE_KEY || !npm_execpath) {
  throw new Error('在发行环境中配置 WORKBENCH_UPDATE_ENDPOINT、WORKBENCH_UPDATE_PUBKEY 和 TAURI_SIGNING_PRIVATE_KEY')
}
const endpoint = new URL(WORKBENCH_UPDATE_ENDPOINT)
if (endpoint.protocol !== 'https:' || endpoint.username || endpoint.password) throw new Error('更新通道需要 HTTPS 地址')
const config = JSON.stringify({
  bundle: { createUpdaterArtifacts:true },
  plugins: { updater: { endpoints:[endpoint.href], pubkey:WORKBENCH_UPDATE_PUBKEY.trim(), requireSignedVersion:true } }
})
const result = spawnSync(process.execPath,[npm_execpath,'tauri','build','--bundles','nsis','--config',config],{stdio:'inherit'})
if (result.error) throw result.error
process.exitCode=result.status ?? 1
