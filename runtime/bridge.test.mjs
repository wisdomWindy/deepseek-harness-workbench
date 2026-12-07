import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { test } from 'node:test'
import { randomUUID } from 'node:crypto'
import { fileURLToPath } from 'node:url'

const bridge = fileURLToPath(new URL('./bridge.mjs', import.meta.url))

async function run(task, options = {}) {
  const child = spawn(process.execPath,[bridge,options.realAdapter?'--wire-test':'--test-transport'],{stdio:['pipe','pipe','pipe']})
  const output = []
  let diagnostics = ''
  child.stderr.setEncoding('utf8').on('data', value => { diagnostics += value })
  const send = value => child.stdin.write(JSON.stringify(value) + '\n')
  const lines = createInterface({ input:child.stdout })
  const done = new Promise((resolve,reject) => {
    child.once('error',reject)
    child.once('close',code => code === 0 ? resolve(output) : reject(new Error(diagnostics || String(code))))
  })
  const timeout = setTimeout(() => child.kill(),10_000)
  try {
    for await (const line of lines) {
      const event = JSON.parse(line)
      output.push(event)
      if (event.kind==='hello') send({method:'run',task})
      if (event.kind==='tool') send({method:'toolResult',id:event.id,ok:true,value:options.toolResult?.(event) ?? '布局已应用'})
      if (event.kind==='steerClaim') send({method:'steerResult',id:event.id,ok:options.acceptSteer!==false})
      if (options.cancel && event.kind==='delta') send({method:'cancel'})
      if (event.kind==='model' && options.realAdapter) {
        if (options.steer && output.filter(item=>item.kind==='model').length===1) {
          send({method:'steer',messages:options.steer})
        }
        const modelIndex = output.filter(item=>item.kind==='model').length - 1
        const tool = options.wireTools?.[modelIndex]
        const response = tool ? [
          ['content_block_start',{index:0,content_block:{type:'tool_use',id:'tool_'+modelIndex,name:tool.name,input:{}}}],
          ['content_block_delta',{index:0,delta:{type:'input_json_delta',partial_json:JSON.stringify(tool.args)}}],
        ] : [
          ['content_block_start',{index:0,content_block:{type:'text',text:''}}],
          ['content_block_delta',{index:0,delta:{type:'text_delta',text:'宿主转发成功'}}],
        ]
        const wire = [
          ['message_start',{message:{id:'m1',type:'message',role:'assistant',model:JSON.parse(event.body).model,content:[],usage:{input_tokens:10,output_tokens:0}}}],
          ...response,
          ['content_block_stop',{index:0}],
          ['message_delta',{delta:{stop_reason:tool?'tool_use':'end_turn',stop_sequence:null},usage:{output_tokens:6}}],
          ['message_stop',{}],
        ].map(([type,data])=>'event: '+type+'\ndata: '+JSON.stringify({type,...data})+'\n\n').join('')
        send({kind:'modelHeaders',id:event.id,status:200,headers:{'content-type':'text/event-stream'}})
        send({kind:'modelChunk',id:event.id,bytes:[...Buffer.from(wire)]})
        send({kind:'modelEnd',id:event.id})
      }
    }
    await done
    assert.equal(output.find(e=>e.kind==='failure')?.code,undefined,diagnostics)
    return output
  } finally {
    clearTimeout(timeout)
  }
}

test('prepares an empty session without a model call and resumes without sending earlier history when disabled', async () => {
  const sessionRoot=await mkdtemp(join(tmpdir(),'scene-prepared-'))
  try {
    const sessionId=randomUUID()
    const task={sessionRoot,sessionId,localId:sessionId,identity:'IDENTITY',identityRev:1,handoff:'',
      memories:[],tools:[],model:'deepseek-flash',prompt:'FIRST_PRIVATE_HISTORY',turnId:randomUUID()}
    const prepared=await run({...task,prepareOnly:true},{realAdapter:true})
    assert.equal(prepared.some(event=>event.kind==='model'),false)
    assert.equal(prepared.find(event=>event.kind==='finish')?.flushed,true)
    await run(task,{realAdapter:true})
    const next=await run({...task,turnId:randomUUID(),prompt:'CURRENT_MESSAGE',includeHistory:false,
      conversation:{summary:'PRIVATE_SUMMARY'}},{realAdapter:true})
    const body=next.find(event=>event.kind==='model').body
    assert.match(body,/CURRENT_MESSAGE/)
    assert.doesNotMatch(body,/FIRST_PRIVATE_HISTORY|PRIVATE_SUMMARY/)
    const shared = await run({...task,turnId:randomUUID(),prompt:'ONE_TIME_DISPATCH',
      attachmentContext:[{kind:'本次派单授权资料',name:'example',body:'PRIVATE_DISPATCH_MATERIAL'}]},{realAdapter:true})
    assert.match(shared.find(event=>event.kind==='model').body,/PRIVATE_DISPATCH_MATERIAL/)
    const later = await run({...task,turnId:randomUUID(),prompt:'AFTER_DISPATCH'},{realAdapter:true})
    assert.doesNotMatch(later.find(event=>event.kind==='model').body,/PRIVATE_DISPATCH_MATERIAL|ONE_TIME_DISPATCH/)
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})
test('binds creative and custom Agent presets and preserves the creative selection on resume', async () => {
  const sessionRoot=await mkdtemp(join(tmpdir(),'scene-agent-presets-'))
  try {
    const sessionId=randomUUID()
    const task={sessionRoot,sessionId,localId:sessionId,identity:'WORKBENCH',identityRev:1,handoff:'',
      memories:[],tools:['read_dsh_creation_guide','save_artifact'],model:'deepseek-flash',prompt:'创建工作台预设',
      turnId:randomUUID(),conversation:{agent_preset:'cordis'}}
    const options={realAdapter:true,wireTools:[{name:'read_dsh_creation_guide',args:{topic:'presets'}}]}
    const first=await run(task,options)
    assert.equal(first.find(event=>event.kind==='ready')?.agentPreset,'cordis')
    assert.deepEqual(first.find(event=>event.kind==='ready')?.tools,task.tools)
    assert.equal(first.find(event=>event.kind==='tool')?.name,'read_dsh_creation_guide')
    assert.match(first.find(event=>event.kind==='model').body,/workbench-agent-preset\.json/)
    const resumed=await run({...task,turnId:randomUUID()},{realAdapter:true})
    assert.equal(resumed.find(event=>event.kind==='ready')?.agentPreset,'cordis')
    const customId=randomUUID()
    const custom=await run({...task,sessionId:customId,localId:customId,turnId:randomUUID(),tools:[],
      conversation:{agent_preset:'custom-qa',custom_preset:{name:'QA',instructions:'CUSTOM_PRESET_SCOPE'}}},{realAdapter:true})
    assert.equal(custom.find(event=>event.kind==='ready')?.agentPreset,'custom-qa')
    assert.match(custom.find(event=>event.kind==='model').body,/CUSTOM_PRESET_SCOPE/)
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})

test('streams, routes tool calls, isolates scene identity and restores the prior session', async () => {
  const sessionRoot=await mkdtemp(join(tmpdir(),'scene-dsh-'))
  try {
    const firstId=randomUUID()
    const first={sessionRoot,sessionId:firstId,identity:'SCENE_ALPHA',identityRev:1,handoff:'',memories:['EPHEMERAL_MEMORY_QA'],tools:['set_scene_layout'],model:'deepseek-flash',prompt:'QA_LAYOUT_TRIGGER',key:'',localId:firstId}
    const firstOutput=await run(first)
    assert.equal(firstOutput.find(e=>e.kind==='hello').packages['@deepseek-ai/dsh-agent'],'0.2.2-rc.5')
    assert.deepEqual(firstOutput.find(e=>e.kind==='ready').tools,first.tools)
    assert.ok(firstOutput.findIndex(e=>e.kind==='ready')<firstOutput.findIndex(e=>e.kind==='observed'))
    assert.equal(firstOutput.find(e=>e.kind==='finish')?.status,'completed')
    assert.equal(firstOutput.filter(e=>e.kind==='tool').length,1)
    assert.equal(firstOutput.find(e=>e.kind==='delta')?.text,'测试流式回复')
    assert.match(firstOutput.find(e=>e.kind==='observed').body,/SCENE_ALPHA.*EPHEMERAL_MEMORY_QA/)
    const resumed=await run({...first,identity:'SCENE_UPDATED',identityRev:2,memories:[],prompt:'QA_RESUMED'})
    const projected=resumed.find(e=>e.kind==='observed').body
    assert.match(projected,/SCENE_UPDATED.*QA_LAYOUT_TRIGGER.*QA_RESUMED/)
    assert.doesNotMatch(projected,/SCENE_ALPHA|EPHEMERAL_MEMORY_QA|布局已应用/)
    const secondId=randomUUID()
    const second=await run({...first,sessionId:secondId,localId:secondId,identity:'SCENE_BETA',memories:[],prompt:'QA_CANCEL_TRIGGER'},{cancel:true})
    assert.equal(second.find(e=>e.kind==='finish')?.status,'cancelled')
    assert.doesNotMatch(second.find(e=>e.kind==='observed').body,/SCENE_ALPHA|SCENE_UPDATED|QA_LAYOUT_TRIGGER/)
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})

test('official DeepSeek adapter makes a text-only request through the host relay', async () => {
  const sessionRoot=await mkdtemp(join(tmpdir(),'scene-dsh-wire-'))
  try {
    const sessionId=randomUUID()
    const result=await run({sessionId,sessionRoot,identity:'WIRE_IDENTITY',identityRev:2,handoff:'',memories:[],tools:[],model:'deepseek-flash',prompt:'WIRE_USER',localId:sessionId},{realAdapter:true})
    const wire=result.find(e=>e.kind==='model')
    assert.ok(wire,JSON.stringify(result))
    assert.equal(wire.headers['x-api-key'],undefined)
    assert.match(wire.body,/WIRE_IDENTITY/)
    assert.match(wire.body,/WIRE_USER/)
    assert.equal(result.find(e=>e.kind==='delta')?.text,'宿主转发成功')
    assert.equal(result.find(e=>e.kind==='finish')?.status,'completed')
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})

test('Ollama selection streams through the same host without cloud authentication', async () => {
  const sessionRoot=await mkdtemp(join(tmpdir(),'scene-dsh-ollama-'))
  try {
    const sessionId=randomUUID()
    const result=await run({sessionId,sessionRoot,identity:'LOCAL_IDENTITY',identityRev:1,handoff:'',memories:[],
      tools:[],model:'ollama:qwen3:4b',prompt:'LOCAL_PROMPT',localId:sessionId},{realAdapter:true})
    const wire=result.find(event=>event.kind==='model')
    assert.ok(wire,JSON.stringify(result))
    assert.equal(JSON.parse(wire.body).model,'qwen3:4b')
    assert.equal(wire.headers['x-api-key'],undefined)
    assert.equal(result.find(event=>event.kind==='delta')?.text,'宿主转发成功')
    assert.equal(result.find(event=>event.kind==='finish')?.status,'completed')
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})

test('steering appends ordered input to the same DSH turn and waits for host admission', async () => {
  const sessionRoot=await mkdtemp(join(tmpdir(),'scene-dsh-steer-'))
  try {
    const sessionId=randomUUID()
    const task={sessionId,sessionRoot,identity:'STEER_IDENTITY',identityRev:1,handoff:'',memories:[],
      tools:[],model:'deepseek-flash',prompt:'FIRST_STEP',localId:sessionId,turnId:randomUUID()}
    const steer=[
      {id:randomUUID(),prompt:'STEER_ONE',attachmentContext:[{name:'ref.txt',text:'ATTACHED_TEXT'}]},
      {id:randomUUID(),prompt:'STEER_TWO',imageMarker:'[workbench:TEST_IMAGE_MARKER]'},
    ]
    const output=await run(task,{realAdapter:true,steer})
    assert.deepEqual(output.find(event=>event.kind==='steerClaim')?.ids,steer.map(message=>message.id))
    const [first, second, extra]=output.filter(event=>event.kind==='model')
    assert.match(first.body,/FIRST_STEP/)
    assert.doesNotMatch(first.body,/STEER_ONE|STEER_TWO/)
    assert.match(second.body,/FIRST_STEP.*STEER_ONE.*ATTACHED_TEXT.*STEER_TWO.*TEST_IMAGE_MARKER/)
    assert.equal(extra,undefined)
    assert.equal(output.find(event=>event.kind==='finish')?.status,'completed')

    const rejected=await run({...task,prompt:'REJECT_STEP',turnId:randomUUID()},
      {realAdapter:true,steer:[{id:randomUUID(),prompt:'REJECTED_STEER'}],acceptSteer:false})
    assert.ok(rejected.find(event=>event.kind==='steerClaim'))
    assert.ok(rejected.filter(event=>event.kind==='model').every(event=>!event.body.includes('REJECTED_STEER')))
    assert.equal(rejected.find(event=>event.kind==='finish')?.status,'completed')
    const resumed=await run({...task,prompt:'RESUMED_AFTER_STEER',turnId:randomUUID()},{realAdapter:true})
    const resumedRequest=resumed.find(event=>event.kind==='model').body
    assert.match(resumedRequest,/STEER_ONE.*STEER_TWO.*RESUMED_AFTER_STEER/)
    assert.doesNotMatch(resumedRequest,/TEST_IMAGE_MARKER|REJECTED_STEER/)
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})

test('conversation compaction trims history through a matching turn and preserves it if the marker is missing', async () => {
  const sessionRoot = await mkdtemp(join(tmpdir(),'scene-dsh-compact-'))
  try {
    const sessionId = randomUUID()
    const turnId = randomUUID()
    const task = {sessionId,sessionRoot,identity:'IDENTITY',identityRev:1,handoff:'',memories:[],tools:[],model:'deepseek-flash',localId:sessionId}
    await run({...task,turnId,prompt:'ORIGINAL_PROMPT'})
    const withSummary = await run({...task,turnId:randomUUID(),prompt:'NEW_PROMPT',
      conversation:{compact_through:turnId,summary:'SUMMARY',goal:'PROJECT_GOAL',plan:true}})
    const projected = withSummary.find(event=>event.kind==='observed').body
    assert.match(projected,/PROJECT_GOAL.*计划模式.*SUMMARY.*NEW_PROMPT/)
    assert.doesNotMatch(projected,/ORIGINAL_PROMPT/)
    const missingMarker = await run({...task,turnId:randomUUID(),prompt:'ANOTHER_PROMPT',
      conversation:{compact_through:randomUUID(),summary:'SUMMARY'}})
    assert.match(missingMarker.find(event=>event.kind==='observed').body,/ORIGINAL_PROMPT.*NEW_PROMPT.*ANOTHER_PROMPT/)
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})

test('skill summaries and selected body only reach the official adapter during the requesting turn', async () => {
  const sessionRoot = await mkdtemp(join(tmpdir(),'scene-dsh-skills-'))
  try {
    const sessionId = randomUUID()
    const task = {sessionId,sessionRoot,identity:'IDENTITY',identityRev:1,handoff:'',memories:[],
      tools:['search_skills','load_skill'],model:'deepseek-flash',localId:sessionId}
    const summary = {id:'selected',revision:'1',name:'RELEVANT_SKILL',description:'RELEVANT_SUMMARY'}
    const output = await run({...task,turnId:randomUUID(),prompt:'TASK_REQUIRING_SKILL'},{
      realAdapter:true,
      wireTools:[
        {name:'search_skills',args:{query:'review'}},
        {name:'load_skill',args:{id:summary.id,revision:summary.revision}},
      ],
      toolResult:event=>event.name==='search_skills' ? [summary] : 'SELECTED_SKILL_BODY',
    })
    const requests = output.filter(event=>event.kind==='model').map(event=>event.body)
    assert.equal(requests.length,3)
    assert.match(requests[0],/search_skills/)
    assert.doesNotMatch(requests[0],/RELEVANT_SUMMARY|SELECTED_SKILL_BODY/)
    assert.match(requests[1],/RELEVANT_SUMMARY/)
    assert.doesNotMatch(requests[1],/SELECTED_SKILL_BODY/)
    assert.match(requests[2],/SELECTED_SKILL_BODY/)
    const next = await run({...task,turnId:randomUUID(),prompt:'UNRELATED_TASK'},{realAdapter:true})
    const nextRequest = next.find(event=>event.kind==='model').body
    assert.match(nextRequest,/UNRELATED_TASK/)
    assert.doesNotMatch(nextRequest,/RELEVANT_SUMMARY|RELEVANT_SKILL|SELECTED_SKILL_BODY/)
  } finally {
    await rm(sessionRoot,{recursive:true,force:true})
  }
})
