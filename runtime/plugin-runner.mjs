import { createInterface } from 'node:readline'
import { runPlugins } from './extensions/plugins.mjs'

const lines = createInterface({input:process.stdin, crlfDelay:Infinity})
const send = frame => process.stdout.write(JSON.stringify(frame)+'\n')
try {
  for await (const line of lines) {
    const result = await runPlugins(process.cwd(), JSON.parse(line))
    send({kind:'result',result})
    break
  }
} catch (error) {
  send({kind:'error',error:String(error?.message ?? error).slice(0,1000)})
} finally {
  lines.close()
  process.stdin.destroy()
}
