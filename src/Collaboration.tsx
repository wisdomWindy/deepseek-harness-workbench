import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { call, projectScope, workspaceFiles, type ProjectArtifact, type Scene } from './api'
import { Modal } from './components'

type Dispatch = {
  id:string; sender:string; receiver:string; goal:string; criteria:string; materials:string; deadline:string; budget:string;
  status:string; receipt:string|null; followup:string|null
}
const statuses: Record<string,string>={pending:'等待回执',overdue:'回执超时',completed:'已完成',failed:'失败',blocked:'卡住',closed:'已关闭'}
type Announcement={id:string;sender:string;body:string;createdAt:string}

export function Collaboration({scene,scenes,close,prepare,report,openSource}:{
  scene:Scene;scenes:Scene[];close:()=>void;prepare:(id:string,prompt:string)=>void;report:(error:unknown)=>void
  openSource:(sceneId:string,sessionId:string,taskId:string)=>void
}) {
  const scope={sceneId:scene.id}
  const items=useQuery({queryKey:['dispatches',scene.id],queryFn:()=>call<Dispatch[]>('dispatches',scope),refetchInterval:3000})
  const announcements=useQuery({queryKey:['announcements',scene.id],queryFn:()=>call<Announcement[]>('inbox_announcements',scope),refetchInterval:3000})
  const [form,setForm]=useState<{kind:'receipt'|'redirect'|'announcement'|'followup';item?:Dispatch}>()
  const [recipient,setRecipient]=useState('')
  const [status,setStatus]=useState('completed')
  const [text,setText]=useState('')
  const [evidence,setEvidence]=useState('')
  const [artifacts,setArtifacts]=useState('')
  const [deadline,setDeadline]=useState('')
  const [busy,setBusy]=useState(false)
  const [share,setShare]=useState<Dispatch>()
  const sceneName=(id:string)=>scenes.find(item=>item.id===id)?.name||id
  const begin=(kind:'receipt'|'redirect'|'announcement'|'followup',item?:Dispatch)=>{
    setRecipient('')
    setStatus('completed')
    setText('')
    setEvidence('')
    setArtifacts('')
    setDeadline('')
    setForm({kind,item})
  }
  const submit=async(command:string,args:Record<string,unknown>)=>{
    setBusy(true)
    try {
      await call(command,{...scope,...args})
      await Promise.all([items.refetch(),announcements.refetch()])
      setForm(undefined)
    } catch(error){report(error)}
    finally{setBusy(false)}
  }
  const formTitles={announcement:'发送公告',receipt:'提交回执',redirect:'调整派单',followup:'向发起场景追问'}
  if(share) return <ShareFiles scene={scene} item={share} close={()=>setShare(undefined)} report={report} />
  if(form) return <Modal title={formTitles[form.kind]} close={()=>setForm(undefined)}>
    <form className="form-stack" onSubmit={event=>{
      event.preventDefault()
      if(form.kind==='announcement')void submit('publish_announcement',{receiver:recipient,body:text})
      if(form.kind==='receipt')void submit('submit_dispatch_receipt',{id:form.item?.id,status,conclusion:text,evidence,artifacts})
      if(form.kind==='followup')void submit('submit_dispatch_followup',{id:form.item?.id,body:text})
      if(form.kind==='redirect')void submit('redirect_dispatch',{id:form.item?.id,receiver:recipient||null,deadline:new Date(deadline).toISOString()})
    }}>
      {(form.kind==='announcement'||form.kind==='redirect')&&<label>接收场景<select required={form.kind==='announcement'} value={recipient} onChange={event=>setRecipient(event.target.value)}>
        <option value="">{form.kind==='announcement'?'请选择':'原接收场景'}</option>
        {scenes.filter(item=>item.id!==scene.id&&item.id!==form.item?.receiver).map(item=><option key={item.id} value={item.id}>{item.name}</option>)}
      </select></label>}
      {form.kind==='redirect'&&<label>新截止时间<input type="datetime-local" required value={deadline} onChange={event=>setDeadline(event.target.value)} /></label>}
      {form.kind==='receipt'&&<label>回执状态<select value={status} onChange={event=>setStatus(event.target.value)}>
        <option value="completed">已完成</option><option value="failed">失败</option><option value="blocked">卡住</option>
      </select></label>}
      {form.kind!=='redirect'&&<label>{form.kind==='announcement'?'公告内容':form.kind==='followup'?'追问内容':'结论'}
        <textarea rows={4} required maxLength={form.kind==='followup'?4096:undefined} value={text}
          onChange={event=>setText(event.target.value)} /></label>}
      {form.kind==='receipt'&&<>
        <label>审查证据<textarea rows={3} required value={evidence} onChange={event=>setEvidence(event.target.value)} /></label>
        <label>产物指针<input value={artifacts} onChange={event=>setArtifacts(event.target.value)} /></label>
      </>}
      <footer className="actions"><button type="button" onClick={()=>setForm(undefined)}>取消</button>
        <button className="primary" disabled={busy}>{form.kind==='redirect'?(recipient?'确认转派':'保存截止时间'):'提交'}</button></footer>
    </form>
  </Modal>
  return <Modal title={scene.name+' · 协作记录'} close={close} wide>
    <section className="grid gap-2">
      <div className="flex items-center justify-between"><h3>收件箱公告</h3><button type="button" onClick={()=>begin('announcement')}>发送公告</button></div>
      {announcements.data?.map(item=><article key={item.id} className="detail-card">
        <small>{sceneName(item.sender)} · {new Date(item.createdAt).toLocaleString('zh-CN')}</small><p className="whitespace-pre-wrap">{item.body}</p>
      </article>)}
    </section>
    {items.data?.map(item=><article className="detail-card" key={item.id}>
      <div className="inline"><strong>{item.goal}</strong><small>{statuses[item.status]}</small></div>
      <p className="muted">{sceneName(item.sender)} → {sceneName(item.receiver)} {item.budget&&' · '+item.budget.replace(/\s*token$/,'')+' token'}</p>
      {item.deadline&&<p className="muted">截止时间 {Number.isNaN(Date.parse(item.deadline))?item.deadline:new Date(item.deadline).toLocaleString('zh-CN')}</p>}
      <p>{item.criteria}</p>{item.materials&&<details><summary>已共享材料</summary><p>{item.materials}</p></details>}
      {item.followup&&<details><summary>{sceneName(item.receiver)} 的追问</summary>
        <p className="whitespace-pre-wrap">{item.followup}</p></details>}
      {item.receipt&&<Receipt value={item.receipt} />}
      {item.receipt&&<ReceiptOutputs sceneId={scene.id} item={item} openSource={openSource} />}
      <footer className="actions">
        {item.receiver===scene.id&&item.status==='pending'&&<>
          <button type="button" onClick={()=>prepare(item.id,['处理协作派单',item.goal,'验收条件',item.criteria,item.materials&&'已共享资料\n'+item.materials].filter(Boolean).join('\n'))}>带入会话</button>
          <button type="button" onClick={()=>begin('receipt',item)}>提交回执</button>
          {!item.followup&&<button type="button" onClick={()=>begin('followup',item)}>向发起场景追问</button>}
        </>}
        {item.sender===scene.id&&['overdue','blocked','pending'].includes(item.status)&&<>
          {item.status==='pending'&&<button type="button" onClick={()=>setShare(item)}>选择派单资料</button>}
          {item.status!=='pending'&&<button type="button" onClick={()=>begin('redirect',item)}>续期或转派</button>}
          <button type="button" disabled={busy} onClick={()=>void submit('submit_dispatch_receipt',{id:item.id,status:'closed',conclusion:'',evidence:'',artifacts:''})}>关闭派单</button>
        </>}
      </footer>
    </article>)}
    {items.isSuccess&&!items.data.length&&<p className="muted">当前场景没有协作派单</p>}
  </Modal>
}

function ReceiptOutputs({sceneId,item,openSource}:{sceneId:string;item:Dispatch;openSource:(sceneId:string,sessionId:string,taskId:string)=>void}) {
  const [open,setOpen]=useState(false)
  const outputs=useQuery({queryKey:['dispatch-outputs',sceneId,item.id],enabled:open,
    queryFn:()=>call<ProjectArtifact[]>('dispatch_outputs',{sceneId,id:item.id})})
  return <details onToggle={event=>setOpen(event.currentTarget.open)}>
    <summary>查看产物来源</summary>
    {outputs.isPending&&<p role="status">正在读取产物</p>}
    {outputs.isError&&<button type="button" onClick={()=>void outputs.refetch()}>重试</button>}
    {outputs.data?.length===0&&<p>暂无产物</p>}
    {outputs.data?.map(output=><p key={output.taskId+output.name}>
      <button type="button" onClick={()=>openSource(item.receiver,output.sessionId,output.taskId)}>{output.name}</button>
    </p>)}
  </details>
}

function ShareFiles({scene,item,close,report}:{scene:Scene;item:Dispatch;close:()=>void;report:(error:unknown)=>void}) {
  const [path,setPath]=useState('')
  const [selection,setSelection]=useState<string[]>()
  const [busy,setBusy]=useState(false)
  const files=useQuery({...workspaceFiles(scene,path),enabled:!!scene.root})
  const shared=useQuery({queryKey:['dispatch-files',scene.id,item.id],
    queryFn:()=>call<string[]>('shared_dispatch_files',{sceneId:scene.id,id:item.id})})
  const selected=selection??shared.data??[]
  return <Modal title="派单资料" close={close}>
    <p>选中的文本以提交时的内容共享，仅供接收场景本次执行使用。最多 6 份，合计 32 KiB。</p>
    {!scene.root&&<p>选择当前项目后可添加文件。</p>}
    {path&&<button type="button" onClick={()=>setPath(path.split('/').slice(0,-1).join('/'))}>返回上一级</button>}
    {files.isError&&<button type="button" onClick={()=>void files.refetch()}>重试读取目录</button>}
    {(files.data??[]).map(file=>file.directory
      ? <button className="block" key={file.path} type="button" onClick={()=>setPath(file.path)}>{file.name} /</button>
      : <label className="check-label" key={file.path}><input type="checkbox" checked={selected.includes(file.path)}
        disabled={busy||(!selected.includes(file.path)&&selected.length>=6)}
        onChange={event=>setSelection(event.target.checked?[...selected,file.path]:selected.filter(value=>value!==file.path))} />{file.name}</label>)}
    {selected.length>0&&<p className="break-all">已选 {selected.join('、')}</p>}
    <footer className="actions">
      <button type="button" disabled={busy||!selected.length} onClick={()=>setSelection([])}>清空选择</button>
      <button type="button" className="primary" disabled={busy||shared.isPending} onClick={()=>{
        setBusy(true)
        void call('share_dispatch_files',{...projectScope(scene),id:item.id,files:selected})
          .then(()=>shared.refetch()).then(close).catch(report).finally(()=>setBusy(false))
      }}>保存共享范围</button>
    </footer>
  </Modal>
}

function Receipt({value}:{value:string}) {
  try {
    const record=JSON.parse(value) as {conclusion?:string;evidence?:string;artifacts?:string}
    if(record?.conclusion)return <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
      <dt>结论</dt><dd>{record.conclusion}</dd><dt>证据</dt><dd>{record.evidence}</dd>
      {record.artifacts&&<><dt>产物</dt><dd>{record.artifacts}</dd></>}
    </dl>
  } catch {}
  return <p>{value}</p>
}
