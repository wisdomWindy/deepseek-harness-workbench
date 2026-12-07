import { useState } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { save } from '@tauri-apps/plugin-dialog'
import { call, formatError, statusLabels, type Memory, type Patch, type Scene, type ToolStep, type Turn } from './api'
import { Markdown, Modal } from './components'
import { Diff } from './Centers'

type Artifact = {name:string; body:string; digest:string}
type DeliveryEvidence = {evidence:string;review:{outputs:string[];verified:boolean[]}|null}
type RecalledMemory = Pick<Memory,'id'|'title'|'scope'|'revision'|'source'>
type DeliveryHandoff = {
  body:string;publishedRevision:number|null;currentRevision:number;currentBody:string;currentSession:boolean
}
type TaskMetrics = {
  model:string;requests:number;tools:number;inputTokens:number|null;outputTokens:number|null
  offPeakNanoUsd:number|null;rateDate:string|null
}
const usdEstimate = new Intl.NumberFormat('en-US',{style:'currency',currency:'USD',minimumFractionDigits:2,maximumFractionDigits:9})
type TaskExecution = {
  project:{root:string|null}|null
  contract:{goal:string;deliverables:string;criteria:string}|null
  initialFilePlan:{readFiles:string[];writeFiles:string[]}|null
  revisions:{revision:number;instruction:string;createdAt:string;readFiles:string[]}[]
  usedSkills:{skillId:string;name:string;revision:number}[]
  phase:string
  attempts:{id:string;ordinal:number;status:string;createdAt:string}[]
  steps:ToolStep[]
  patches:Patch[]
  canRetry:boolean
}
const patchLabels:Record<string,string> = {
  pending:'待审批', applying:'正在写入', applied:'已写入', verify:'待核对', rejected:'已拒绝', expired:'已失效', conflict:'文件内容冲突',
  restoring:'正在恢复', 'restore-verify':'恢复待核对', restored:'已恢复',
  'backup-applied':'历史已写入', 'backup-verify':'历史变更待核对',
}
const taskPhases:Record<string,string> = {...statusLabels,'awaiting-approval':'待授权','awaiting-review':'待验收',blocked:'受阻',delivered:'已交付'}

export function TaskDetails({scene,turn,pending,close,report,retry,archivedSession}:{scene:Scene;turn:Turn;pending:number;close:()=>void;report:(error:unknown)=>void;retry?:(checkpoint:boolean)=>void;archivedSession?:string}) {
  const scope={sceneId:scene.id,taskId:turn.id}
  const executionScope={...scope,sessionId:archivedSession??scene.sessionId}
  const client=useQueryClient()
  const artifacts=useQuery({queryKey:['artifacts',scene.id,turn.id],queryFn:()=>call<Artifact[]>('task_artifacts',scope)})
  const delivery=useQuery({queryKey:['delivery',scene.id,turn.id],queryFn:()=>call<DeliveryEvidence|null>('delivery_evidence',scope)})
  const handoff=useQuery({
    queryKey:['delivery-handoff',scene.id,turn.id], enabled:!archivedSession&&!!delivery.data,
    queryFn:()=>call<DeliveryHandoff|null>('delivery_handoff',scope),
  })
  const recalled=useQuery({queryKey:['task-memory',scene.id,turn.id],queryFn:()=>call<RecalledMemory[]>('task_memory_revisions',scope)})
  const metrics=useQuery({queryKey:['task-metrics',scene.id,turn.id],queryFn:()=>call<TaskMetrics|null>('task_metrics',scope)})
  const execution=useQuery({queryKey:['task-execution',scene.id,turn.id],queryFn:()=>call<TaskExecution>('task_execution',executionScope),
    refetchInterval:turn.status==='running'?1500:false})
  const [evidence,setEvidence]=useState('')
  const [outputReview,setOutputReview]=useState<Record<number,string>>({})
  const [criteriaReview,setCriteriaReview]=useState<Record<number,boolean>>({})
  const [presetImport,setPresetImport]=useState<'saving'|'saved'>()
  const [working,setWorking]=useState(false)
  const [verifying,setVerifying]=useState(false)
  const [restorePreview,setRestorePreview]=useState<string>()
  const verify = async (command:string, args:Record<string,unknown>)=>{
    setVerifying(true)
    try {
      await call(command,{...executionScope,...args})
      await Promise.all([execution.refetch(),client.invalidateQueries({queryKey:['patches',scene.id]}),
        client.invalidateQueries({queryKey:['files',scene.id]})])
    } catch(error) {report(error);void execution.refetch()}
    finally{setVerifying(false)}
  }
  const retryable=['failed','cancelled','interrupted'].includes(turn.status)
  const projectMatches=!execution.data?.project||execution.data.project.root===scene.root
  const estimatedCost=metrics.data?.offPeakNanoUsd
  const rows=(value?:string)=>value?.split(/\r?\n/).map(row=>row.trim()).filter(Boolean)??[]
  const expectedOutputs=rows(execution.data?.contract?.deliverables)
  const criteria=rows(execution.data?.contract?.criteria)
  const sources=[
    ...(artifacts.data??[]).map(item=>({id:'artifact:'+item.name,label:item.name})),
    ...(execution.data?.patches??[]).filter(item=>['applied','backup-applied'].includes(item.state)).map(item=>({id:'patch:'+item.id,label:item.path})),
    ...(turn.reply.trim()?[{id:'reply',label:'本回合回复'}]:[]),
  ]
  const review={outputs:expectedOutputs.map((_,index)=>outputReview[index]??''),verified:criteria.map((_,index)=>!!criteriaReview[index])}
  const initialFilePlan=execution.data?.initialFilePlan
  const canAccept=execution.isSuccess&&(!expectedOutputs.length||artifacts.isSuccess)
    &&review.outputs.every(output=>sources.some(source=>source.id===output))&&review.verified.every(Boolean)
    &&!execution.data?.steps.some(step=>step.status==='verify')
  return <Modal title="任务详情" close={close} wide>
    <div className="inline"><strong>{taskPhases[execution.data?.phase ?? turn.status] || turn.status}</strong><small>{new Date(turn.createdAt).toLocaleString('zh-CN')}</small></div>
    <article className="detail-card"><h3>用户输入</h3><p>{turn.prompt}</p>
    </article>
    {execution.data?.contract&&<article className="detail-card"><h3>任务约定</h3><dl className="grid gap-1">
      {execution.data.contract.goal&&<><dt>任务目标</dt><dd className="whitespace-pre-wrap">{execution.data.contract.goal}</dd></>}
      {execution.data.contract.deliverables&&<><dt>预期交付物</dt><dd className="whitespace-pre-wrap">{execution.data.contract.deliverables}</dd></>}
      {execution.data.contract.criteria&&<><dt>验收项</dt><dd className="whitespace-pre-wrap">{execution.data.contract.criteria}</dd></>}
    </dl></article>}
    {execution.data&&(initialFilePlan||execution.data.revisions.length>0)&&<article className="detail-card">
      <h3>任务计划版本</h3>
      <details className="mb-2" open={!!initialFilePlan}>
        <summary>v1 · 发起任务</summary>
        <p className="whitespace-pre-wrap">{execution.data.contract?.goal||turn.prompt}</p>
        {initialFilePlan?<dl className="grid gap-1">
          <dt>可读文件</dt><dd className="break-all">{initialFilePlan.readFiles.join('、')||'无'}</dd>
          <dt>可修改文件</dt><dd className="break-all">{initialFilePlan.writeFiles.join('、')||'无'}</dd>
        </dl>:<p className="text-xs">这条任务记录中没有初始文件清单。</p>}
      </details>
      {execution.data.revisions.map(item=><details key={item.revision} className="mb-2">
        <summary>v{item.revision} · 已接收插话 · {new Date(item.createdAt).toLocaleString('zh-CN')}</summary>
        <p className="whitespace-pre-wrap">{item.instruction}</p>
        {item.readFiles.length>0&&<p className="break-all">新增只读文件 {item.readFiles.join('、')}</p>}
      </details>)}
      {execution.data.revisions.length>0&&<p className="text-xs">插话选择的新增项目文件按只读授权。技能和连接器沿用当前任务授权。</p>}
    </article>}
    {execution.isPending&&<p role="status">正在读取任务记录</p>}
    {execution.isError&&<p role="alert" className="error-text">{formatError(execution.error)} <button onClick={()=>void execution.refetch()}>重新读取</button></p>}
    {execution.data&&<article className="detail-card">
      <h3>执行尝试</h3>
      <p className="break-all">任务项目 · {execution.data.project?.root ||
        (execution.data.project?'未选择项目目录':'历史记录未保存项目范围')}</p>
      <ol className="m-0 grid gap-1 pl-5">{execution.data.attempts.map(item=><li key={item.id}>
        第 {item.ordinal} 次 · {statusLabels[item.status]||item.status} · {new Date(item.createdAt).toLocaleString('zh-CN')}
        {item.id===turn.id&&' · 当前记录'}
      </li>)}</ol>
    </article>}
    {!!execution.data?.steps.length&&<article className="detail-card"><h3>工具记录</h3>
      {execution.data.steps.map(step=><details key={step.ordinal} className="rounded-md border border-[var(--border)] p-2">
        <summary className="cursor-pointer">{step.tool} · {patchLabels[step.status]||(step.status==='reviewed'?'已核对':statusLabels[step.status]||step.status)}</summary>
        {step.summary&&<p>{step.summary}</p>}
        {step.artifact&&<p>产物 · {step.artifact}</p>}
        {step.patchId&&<p>文件 · {execution.data.patches.find(patch=>patch.id===step.patchId)?.path}</p>}
        {!archivedSession&&step.status==='verify'&&<button type="button" disabled={verifying} onClick={()=>
          void verify('acknowledge_task_step',{ordinal:step.ordinal})}>已核对结果</button>}
      </details>)}
    </article>}
    {execution.data?.steps.length===0&&turn.activity!=='[]'&&<article className="detail-card">
      <h3>工具记录</h3><ul className="m-0 grid gap-1 pl-5">{(JSON.parse(turn.activity) as string[]).map((item,index)=><li key={index}>{item}</li>)}</ul>
    </article>}
    {execution.data?.patches.map(patch=><details className="detail-card" key={patch.id}>
      <summary>{patch.path} · {patchLabels[patch.state]||patch.state}</summary>
      <p className="path-text">{patch.root}</p>
      <Diff before={patch.before} after={patch.body} />
      {!archivedSession&&['verify','restore-verify'].includes(patch.state)&&<button type="button" disabled={verifying||patch.root!==scene.root} onClick={()=>
        void verify('verify_task_patch',{patchId:patch.id})}>回读项目文件</button>}
      {!archivedSession&&patch.state==='applied'&&patch.root===scene.root&&(restorePreview===patch.id
        ? <div className="grid gap-2">
          <p>恢复预览 · 将文件恢复到应用此变更前的版本</p>
          <Diff before={patch.body} after={patch.before} />
          <div className="actions">
            <button type="button" disabled={verifying} onClick={()=>setRestorePreview(undefined)}>取消</button>
            <button type="button" disabled={verifying} onClick={()=>void verify('restore_task_patch',{patchId:patch.id})}>确认恢复文件</button>
          </div>
        </div>
        : <button type="button" onClick={()=>setRestorePreview(patch.id)}>预览恢复</button>)}
    </details>)}
    {metrics.data&&<article className="detail-card"><h3>本次任务用量 · {metrics.data.model}</h3>
      <p>模型请求 {metrics.data.requests} · 工具调用 {metrics.data.tools} / 25</p>
      {(metrics.data.inputTokens!=null||metrics.data.outputTokens!=null)&&
        <p>供应商计量 · 输入 {metrics.data.inputTokens?.toLocaleString()??'—'} · 输出 {metrics.data.outputTokens?.toLocaleString()??'—'} token</p>}
      {estimatedCost!=null&&<p>
        公开价目估算 {usdEstimate.format(estimatedCost/1e9)} 至 {usdEstimate.format(estimatedCost/5e8)} · 谷峰区间 · 价目核对日 {metrics.data.rateDate}
      </p>}
    </article>}
    {!!recalled.data?.length&&<article className="detail-card"><h3>本任务选用的记忆</h3>
      <ul className="m-0 grid gap-1 pl-5">{recalled.data.map(item=>
        <li key={item.id}>{item.title} · v{item.revision}{item.source&&' · '+item.source}</li>)}</ul>
    </article>}
    {!!execution.data?.usedSkills.length&&<article className="detail-card">
      <h3>本任务加载的技能</h3>
      <ul className="grid gap-2 pl-5">{execution.data.usedSkills.map(skill=><li key={skill.skillId+'-'+skill.revision}>
        {skill.name} · v{skill.revision}
      </li>)}</ul>
    </article>}
    {artifacts.data?.map(item=><details className="detail-card" key={item.name}>
      <summary>{item.name}</summary><Markdown>{item.body}</Markdown><small title={item.digest}>SHA-256 {item.digest.slice(0,16)}</small>
      <button type="button" onClick={()=>void navigator.clipboard.writeText(`${item.name} · ${scene.id}/${executionScope.sessionId}/${turn.id} · SHA-256 ${item.digest}`).catch(report)}>复制来源</button>
      <button type="button" onClick={()=>void save({defaultPath:item.name}).then(path=>path
        ? call('save_task_artifact',{...scope,name:item.name,digest:item.digest,path}) : undefined).catch(report)}>另存原文</button>
      {item.name==='workbench-agent-preset.json'&&turn.status==='completed'&&<button type="button" disabled={!!presetImport} onClick={()=>{
        setPresetImport('saving')
        void call('import_agent_preset',{...scope,digest:item.digest})
          .then(()=>client.invalidateQueries({queryKey:['agent-presets']}))
          .then(()=>setPresetImport('saved')).catch(error=>{setPresetImport(undefined);report(error)})
      }}>{presetImport==='saved'?'已添加到新会话预设':presetImport==='saving'?'正在添加':'添加为 Agent 预设'}</button>}
    </details>)}
    {pending>0&&<p className="muted">{pending} 项文件变更待处理</p>}
    {delivery.data ? <article className="detail-card"><h3>已确认交付</h3><p>{delivery.data.evidence}</p>
      {delivery.data.review?.outputs.map((id,index)=><p key={index}>{expectedOutputs[index]} · {
        sources.find(source=>source.id===id)?.label??(id.startsWith('patch:')?'曾应用的文件变更':id.replace(/^artifact:/,''))
      }</p>)}
      {!!delivery.data.review?.verified.length&&<p>已核对 {delivery.data.review.verified.length} 项验收条件</p>}
    </article> :
      !archivedSession&&turn.status==='completed'&&<form className="form-stack" onSubmit={event=>{
        event.preventDefault();setWorking(true)
        void call('accept_delivery',{...scope,evidence,review}).then(()=>{
          void client.invalidateQueries({queryKey:['memory',scene.id]})
          return Promise.all([delivery.refetch(),execution.refetch()])
        }).catch(report).finally(()=>setWorking(false))
      }}>
        {!!expectedOutputs.length&&<fieldset className="form-stack"><legend>预期交付物</legend>
          {expectedOutputs.map((item,index)=><label key={index}>{item}
            <select required value={outputReview[index]??''} onChange={event=>setOutputReview({...outputReview,[index]:event.target.value})}>
              <option value="">选择已核对的证据</option>
              {sources.map(source=><option key={source.id} value={source.id}>{source.label}</option>)}
            </select>
          </label>)}
        </fieldset>}
        {!!criteria.length&&<fieldset className="form-stack"><legend>验收条件</legend>
          {criteria.map((item,index)=><label className="check-label" key={index}>
            <input type="checkbox" checked={!!criteriaReview[index]} onChange={event=>setCriteriaReview({...criteriaReview,[index]:event.target.checked})} />{item}
          </label>)}
        </fieldset>}
        <label>验收结果与证据<textarea rows={3} required value={evidence} onChange={event=>setEvidence(event.target.value)} /></label>
        <footer className="actions"><button className="primary" disabled={working || pending>0 || !canAccept}>确认交付</button></footer>
      </form>}
    {handoff.isError&&<p role="alert" className="error-text">读取交接草稿失败 <button type="button" onClick={()=>void handoff.refetch()}>重试</button></p>}
    {handoff.data&&<DeliveryHandoffEditor key={turn.id} handoff={handoff.data}
      projectMatches={projectMatches}
      reload={async ()=>{
        const result=await handoff.refetch({throwOnError:true})
        return result.data
      }}
      publish={async (body,expected)=>{
        await call('publish_delivery_handoff',{...executionScope,body,expected})
        await Promise.all([
          handoff.refetch(),
          client.invalidateQueries({queryKey:['handoffs',scene.id]}),
          client.invalidateQueries({queryKey:['scenes']}),
        ])
      }} />}
    {retry&&retryable&&execution.data?.canRetry&&<footer className="actions">
      {!projectMatches&&<p>请先授权并切换到原任务的项目目录。</p>}
      <button disabled={!projectMatches} onClick={()=>retry(false)}>将原消息带回草稿</button>
      <button disabled={!projectMatches} onClick={()=>retry(true)}>从检查点继续</button>
    </footer>}
    {retry&&retryable&&execution.data?.canRetry===false&&<p className="muted">先处理待核对的操作，或查看已有的后续尝试。</p>}
  </Modal>
}

function DeliveryHandoffEditor({handoff,projectMatches,reload,publish}:{
  handoff:DeliveryHandoff;projectMatches:boolean;reload:()=>Promise<DeliveryHandoff|null|undefined>;
  publish:(body:string,expected:number)=>Promise<void>
}) {
  const [editing,setEditing]=useState<{body:string;expected:number}>()
  const [working,setWorking]=useState(false)
  const [error,setError]=useState('')
  const [showCurrent,setShowCurrent]=useState(false)
  const body=editing?.body??handoff.body
  const size=new TextEncoder().encode(body.trim()).byteLength
  const published=handoff.publishedRevision!==null
  const editable=!published&&handoff.currentSession&&projectMatches
  return <section className="detail-card space-y-2">
    <h3>{published?`交付交接 · v${handoff.publishedRevision}`:'交接草稿'}</h3>
    {!published&&handoff.currentBody&&<details open={showCurrent} onToggle={event=>setShowCurrent(event.currentTarget.open)}>
      <summary>查看当前交接 · v{handoff.currentRevision}</summary>
      <p className="whitespace-pre-wrap break-words">{handoff.currentBody}</p>
    </details>}
    {editable?<form className="form-stack" onSubmit={event=>{
      event.preventDefault()
      setWorking(true)
      setError('')
      void publish(body,editing?.expected??handoff.currentRevision)
        .catch(reason=>setError(formatError(reason))).finally(()=>setWorking(false))
    }}>
      <label>审阅与编辑交接<textarea rows={9} value={body} disabled={working}
        onChange={event=>setEditing({body:event.target.value,expected:editing?.expected??handoff.currentRevision})} /></label>
      <p className="muted">{size} / 4096 字节。保存后，原交接可在会话归档中查阅。</p>
      {error&&<p role="alert" className="error-text">{error} <button type="button" onClick={()=>{
        setWorking(true)
        void reload().then(value=>{
          if(value) setEditing({body,expected:value.currentRevision})
          setShowCurrent(true)
          setError('')
        }).catch(reason=>setError(formatError(reason))).finally(()=>setWorking(false))
      }}>重新读取当前交接</button></p>}
      <footer className="actions"><button type="submit" className="primary" disabled={working||!size||size>4096}>保存为当前交接</button></footer>
    </form>:<>
      {!published&&<p className="muted">{handoff.currentSession?'切换到任务所属项目后可以保存。':'草稿来自已归档会话。'}</p>}
      <details><summary>查看交接内容</summary><Markdown>{handoff.body}</Markdown></details>
    </>}
  </section>
}
