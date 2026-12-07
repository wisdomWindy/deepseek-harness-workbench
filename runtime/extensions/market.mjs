import { readFile, mkdir, writeFile, rename } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { setTimeout as delay } from 'node:timers/promises'
import { boot } from '@deepseek-ai/dsh-app-boot'
import PluginManager from '@deepseek-ai/dsh-plugin-manager'
import PluginMarket from '@deepseek-ai/dsh-plugin-market'

const installAnchor = fileURLToPath(new URL('./package.json', import.meta.url))
const pnpm = fileURLToPath(new URL('./node_modules/pnpm/bin/pnpm.mjs', import.meta.url))

export async function market(directory, request, nextControl, sendProgress) {
  const dir = join(directory, 'profile')
  const manifest = join(dir, 'package.json')
  const root = join(dir, 'cordis.yml')
  const indexesFile = join(directory, 'indexes.json')
  const registriesFile = join(directory, 'installed-registries.json')
  await mkdir(dir, { recursive:true })
  const create = (path, contents) => writeFile(path, contents, { flag:'wx' })
    .catch(error => { if (error.code !== 'EEXIST') throw error })
  await create(manifest, JSON.stringify({ name:'workbench-plugins', private:true, dsh:{profile:{bundles:[]}} }))
  await create(root, '[]\n')
  await create(join(dir, 'pnpm-workspace.yaml'), 'nodeLinker: hoisted\npackageImportMethod: copy\nstrictPeerDependencies: true\n')
  const indexes = await readFile(indexesFile, 'utf8').then(JSON.parse, error => {
    if (error.code !== 'ENOENT') throw error
    return []
  })
  const saveJson = async (path, value) => {
    const temp = path + '.tmp'
    await writeFile(temp, JSON.stringify(value))
    await rename(temp, path)
  }
  if (request.action === 'indexes') return indexes
  if (request.action === 'setIndexes') {
    const urls = [...new Set(request.indexes)]
    if (urls.length > 20 || urls.some(url => typeof url !== 'string' || url.length > 2048 || !/^(https?:\/\/|git\+https:\/\/)[^\s]+$/u.test(url))) {
      throw new Error('请输入有效的 JSON 或 Git HTTPS 索引地址')
    }
    await saveJson(indexesFile, urls)
    return urls
  }
  const savedRegistries = await readFile(registriesFile, 'utf8').then(data => new Map(Object.entries(JSON.parse(data))), error => {
    if (error.code !== 'ENOENT') throw error
    return new Map()
  })
  const registry = request.registry ?? savedRegistries.get(request.name)
  const rememberRegistry = async result => {
    const used = result.registries?.at(-1)
    if (result.bundle && typeof used === 'string' && ['applied','restart-required'].includes(result.application)) {
      savedRegistries.set(result.bundle, used)
      await saveJson(registriesFile, Object.fromEntries(savedRegistries))
    }
  }
  const profile = {
    name:'workbench', dir, patchPath:join(dir,'cordis.patch.yml'), installAnchor,
    cwd:dir, home:directory, startedBundles:[], overlayPaths:[], telemetryDisabledEnv:'1',
    packageManager:{ command:process.execPath, args:[pnpm], env:{ COREPACK_ENABLE_PROJECT_SPEC:'0' } },
  }
  const ctx = await boot('scene-workbench', root, [], async context => {
    context.provide('profileContext', profile)
    await context.plugin(PluginManager, { registry:'https://registry.npmjs.org/' })
    await context.plugin(PluginMarket, { indexes, detailCacheDir:join(directory,'index-cache'), maxBytes:8*1024*1024 })
    if (request.requestId) {
      context.on('plugin-manager/install-state', event => {
        if (event.requestId === request.requestId) sendProgress(event.phase)
      })
      context.on('plugin-manager/update-state', event => {
        if (event.requestId === request.requestId) sendProgress(event.step)
      })
    }
  }, import.meta.url)
  let settled = false
  try {
    const manager = ctx.pluginManager
    if (request.requestId && nextControl && ['install','update'].includes(request.action)) {
      void nextControl().then(async frame => {
        if (frame.value && JSON.parse(frame.value).cancel === true) {
          while (!settled) {
            const {status} = await manager.cancelInstall(request.requestId)
            if (status === 'too-late') sendProgress('cancel-too-late')
            if (status !== 'not-running') return
            await delay(100)
          }
        }
      }).catch(() => {})
    }
    switch (request.action) {
      case 'installed': return (await manager.listBundles()).filter(bundle => bundle.installed || bundle.optional || bundle.enabled)
      case 'search': {
        if (!indexes.includes(request.url)) throw new Error('请先添加该索引源')
        return await ctx.pluginMarket.search(request.url, {
          text:request.text, sort:{kind:'relevance'}, offset:request.offset ?? 0, limit:30, fetchedAt:request.fetchedAt,
        })
      }
      case 'marketDetail': {
        if (!indexes.includes(request.url)) throw new Error('请先添加该索引源')
        return await ctx.pluginMarket.readEntryDetail(request.url, request.name, request.version, 'zh-CN', {
          refresh: request.refresh === true,
        })
      }
      case 'bundleDetail': return await manager.readBundleDetail(request.name, 'zh-CN')
      case 'inspect': return await manager.inspect(request.spec, { registry:request.registry })
      case 'install': {
        const result = await manager.installBundle(request.spec, {
          registry, enabled:false, saveExact:true, requestId:request.requestId, approvedBuilds:request.approvedBuilds,
        })
        await rememberRegistry(result)
        return result
      }
      case 'toggle': return await manager.setBundleEnabled(request.name, request.enabled)
      case 'remove': {
        const result = await manager.removeBundle(request.name)
        if (result.changed && result.application !== 'failed' && savedRegistries.delete(request.name)) {
          await saveJson(registriesFile, Object.fromEntries(savedRegistries))
        }
        return result
      }
      case 'versions': return await manager.listVersions(request.name, { registry })
      case 'update': {
        const result = await manager.updateBundle(request.name, request.version, {
          spec:request.gitSpec, registry, requestId:request.requestId, approvedBuilds:request.approvedBuilds,
        })
        await rememberRegistry(result.result)
        return result
      }
      default: throw new Error('插件操作无效')
    }
  } finally {
    settled = true
    await ctx.fiber.dispose()
  }
}
