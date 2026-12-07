import { randomUUID } from 'node:crypto'
import { Context } from '@deepseek-ai/cordis'
import AgentRegistry from '@deepseek-ai/dsh-agent'
import AgentLoop from '@deepseek-ai/dsh-agent-loop'
import ComputerUse from '@deepseek-ai/dsh-computer-use'
import { connectCua } from '@deepseek-ai/dsh-cua/bridge'
import * as Windows from '@deepseek-ai/dsh-cua-windows'
import Llm from '@deepseek-ai/dsh-llm'
import Session from '@deepseek-ai/dsh-session'
import Projections from '@deepseek-ai/dsh-session-projection'
import LocalSubprocess from '@deepseek-ai/dsh-subprocess-local'
import SystemPrompt from '@deepseek-ai/dsh-system-prompt'
import Tools from '@deepseek-ai/dsh-tools'
import * as NativeToolRegistry from '@deepseek-ai/dsh-tool-registry-native'
import UserQuestions from '@deepseek-ai/dsh-user-questions'

export async function desktop(request, approve) {
  const ctx = new Context()
  const signal = AbortSignal.timeout(150_000)
  try {
    await ctx.plugin(Llm)
    await ctx.plugin(Session)
    await ctx.plugin(Projections)
    await ctx.plugin(SystemPrompt)
    await ctx.plugin(Tools)
    await ctx.plugin(NativeToolRegistry)
    await ctx.plugin(AgentRegistry)
    await ctx.plugin(AgentLoop, {agents:[]})
    await ctx.plugin(UserQuestions)
    await ctx.plugin(LocalSubprocess)
    await ctx.plugin(ComputerUse)
    await ctx.plugin(Windows, { helperPath:request.helper, agentPreset:false, requireSystemInputApproval:true })
    const handle = await ctx.agents.create({sessionId:randomUUID()})
    const agent = handle.agent
    agent.ctx.on('user-questions/request', async question => {
      const item = question.questions[0]
      if (!item || question.questions.length !== 1 || item.intent?.kind !== 'approval') {
        throw new Error('Windows 提供方返回了未知的授权请求')
      }
      const allowed = await approve(item.intent.subject?.name ?? request.app, item.id)
      return {answers:[{id:item.id, selected:[allowed ? item.intent.approve : item.intent.reject]}]}
    })
    const tool = ctx.tools.get('cua', agent)
    if (!tool) throw new Error('Windows Computer Use 工具未加载')
    const cua = connectCua(() => operation => tool.execute(operation, {
      agent, signal, callId:randomUUID(), deferContext:()=>{},
    }))
    const matches = (await cua.findApps(request.app)).filter(item =>
      item.displayName.toLowerCase() === request.app.toLowerCase() || item.id === request.app)
    const app = await cua.getApp(matches.length === 1 ? matches[0].id : request.app)
    const windows = await app.getWindows()
    const targets = windows.filter(window => !request.window || window.title === request.window)
    if (targets.length !== 1 || (!request.window && request.operation !== 'observe')) {
      return {windows:windows.map(window => window.title), status:'choose-window'}
    }
    const [target] = targets
    const window = await app.getWindow(target.windowId)
    const checkWindow = async () => {
      const current = (await app.getWindows()).find(window => window.windowId === target.windowId)
      if (!current || current.title !== target.title) throw new Error('目标窗口已变化，请重新指定窗口')
    }
    const observe = () => window.getAccessibilityTree({maxElements:180,maxDepth:12})
    const element = async (name, writable = false) => {
      const elements = (await observe()).split('\n')
        .filter(line => line.includes(name) && (!writable || line.includes('valueWritable=true')))
        .map(line => /^\s*-\s+\[([^\]]+)\]/u.exec(line)?.[1]).filter(Boolean)
      if (elements.length !== 1) throw new Error('当前窗口中未找到唯一匹配的控件')
      return elements[0]
    }
    switch (request.operation) {
      case 'observe': return await observe()
      case 'type': {
        const control = request.element && await element(request.element, true)
        await checkWindow()
        const action = control
          ? await window.setValue(control, request.text)
          : await window.typeText(request.text)
        return {...action, window:target.title}
      }
      case 'invoke': {
        const control = await element(request.element)
        await checkWindow()
        const action = await window.invoke(control)
        return {...action, window:target.title}
      }
      default: throw new Error('桌面操作无效')
    }
  } finally {
    await ctx.fiber.dispose()
  }
}
