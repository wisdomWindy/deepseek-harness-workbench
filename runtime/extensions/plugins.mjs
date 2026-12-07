import { readFile } from 'node:fs/promises'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  auditStartupEntries, boot, createRuntimeResolution, loadProfileDirectory, PluginPackages, readProfilePatches,
} from '@deepseek-ai/dsh-app-boot'
import AgentRegistry from '@deepseek-ai/dsh-agent'
import AgentLoop from '@deepseek-ai/dsh-agent-loop'
import Llm from '@deepseek-ai/dsh-llm'
import Session from '@deepseek-ai/dsh-session'
import Projections from '@deepseek-ai/dsh-session-projection'
import SystemPrompt from '@deepseek-ai/dsh-system-prompt'
import Tools from '@deepseek-ai/dsh-tools'
import * as NativeToolRegistry from '@deepseek-ai/dsh-tool-registry-native'
import { randomUUID } from 'node:crypto'

export async function runPlugins(dir, request) {
  const installAnchor = fileURLToPath(new URL('./package.json', import.meta.url))
  const manifest = JSON.parse(await readFile(join(dir,'package.json'),'utf8'))
  const expected = manifest.dsh?.profile?.bundles ?? []
  const profile = loadProfileDirectory('scene-workbench', dir, installAnchor)
  const profileContext = {
    name:'workbench', dir, patchPath:profile.patchPath, installAnchor, cwd:dir, home:dir,
    startedBundles:profile.layers.map(layer=>layer.packageName), overlayPaths:[], telemetryDisabledEnv:'1',
  }
  const resolution = await createRuntimeResolution({installAnchor, profile, home:dir})
  const ctx = await boot('scene-workbench', join(dir,'cordis.yml'),
    readProfilePatches('scene-workbench', profileContext, profile), async context => {
      context.provide('profileContext', profileContext)
      await context.plugin(PluginPackages,{resolution})
      await context.plugin(Llm)
      await context.plugin(Session)
      await context.plugin(Projections)
      await context.plugin(SystemPrompt)
      await context.plugin(Tools)
      await context.plugin(NativeToolRegistry)
      await context.plugin(AgentRegistry)
      await context.plugin(AgentLoop,{agents:[]})
    })
  try {
    const unavailable = profile.skippedBundles.map(item=>({name:item.packageName, reason:item.reason}))
    if (request.action === 'status') {
      const warnings = []
      await auditStartupEntries(ctx,'scene-workbench',message=>warnings.push(message.slice(0,1000)))
      return {selected:expected, loaded:profileContext.startedBundles, unavailable, warnings}
    }
    const handle = await ctx.agents.create({sessionId:randomUUID()})
    const agent = handle.agent
    if (request.action === 'list') {
      return ctx.tools.getAll(agent).map(tool=>({name:tool.name, description:tool.description, parameters:tool.parameters}))
    }
    const definition = ctx.tools.get(request.tool, agent)
    if (!definition) throw new Error('当前 DSH profile 未提供此工具')
    return await definition.execute(request.arguments,{
      agent, callId:randomUUID(), signal:AbortSignal.timeout(25_000), deferContext:()=>{},
    })
  } finally {
    await ctx.fiber.dispose()
  }
}
