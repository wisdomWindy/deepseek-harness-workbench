import { createInterface } from 'node:readline'

const lines = createInterface({input:process.stdin, crlfDelay:Infinity})
const frames = lines[Symbol.asyncIterator]()
const send = frame => process.stdout.write(JSON.stringify(frame) + '\n')
try {
  const first = await frames.next()
  if (first.done) throw new Error('请求缺失')
  const { mode, data, request } = JSON.parse(first.value)
  let result
  if (mode === 'market') {
    const { market } = await import('./market.mjs')
    result = await market(data, request, () => frames.next(),
      stage => send({kind:'progress', requestId:request.requestId, stage}))
  } else if (mode === 'desktop') {
    const { desktop } = await import('./desktop.mjs')
    result = await desktop(request, async (app, question) => {
      send({kind:'approval', app, question})
      const answer = await frames.next()
      return !answer.done && JSON.parse(answer.value).approved === true
    })
  } else throw new Error('运行模式无效')
  send({kind:'result', result})
} catch (error) {
  send({kind:'error', error:String(error?.message ?? error).slice(0, 1000)})
} finally {
  lines.close()
  process.stdin.destroy()
}
