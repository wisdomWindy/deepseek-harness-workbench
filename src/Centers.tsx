import { useEffect, useState } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useSearchParams } from 'react-router'
import { open, save } from '@tauri-apps/plugin-dialog'
import { Cable, Layers3, LockKeyhole, Search, ShieldCheck } from 'lucide-react'
import { call, models as supportedModels, projectScope, type Audit, type Connection, type Scene, type Skill } from './api'
import { Markdown, Modal } from './components'
import { Connectors } from './Connectors'

type Props = { scene:Scene; scenes:Scene[]; connection?:Connection; report:(error:unknown)=>void }
type PageProps = Pick<Props,'scene'|'report'>
const auditLabels: Record<string,string> = {
  user:'本机用户',host:'宿主',agent:'AI',outbound:'出站',write:'文件写入',delete:'删除',execution:'执行',directory:'目录授权',
  conflict:'文件冲突',rejected:'已拒绝',applied:'已应用',restored:'已恢复',verify:'待核对',
  'restore-verify':'恢复待核对',cleared:'已清理',allowed:'已允许',revoked:'已撤销',submitted:'已发起',
  completed:'已完成',failed:'执行失败',interrupted:'已中断',cancelled:'已取消',approved:'已批准',ended:'任务已结束',
}

export function Centers({ view, ...props }: Props & { view:string }) {
  if (view==='skills') return <Skills key={props.scene.id} {...props} />
  return <Security {...props} />
}

export function Diff({before,after}:{before:string;after:string}) {
  return <div className="diff"><div><header>当前内容</header><pre>{before}</pre></div><div><header>拟应用内容</header><pre>{after}</pre></div></div>
}

const candidateStates: Record<string,string> = { draft:'待回放', validated:'回放通过 · 待审核', failed:'回放失败', rejected:'已拒绝', published:'已发布', 'rolled-back':'已回滚' }

function ReplaySummary({value}:{value:string|null}) {
  if (!value) return null
  const report=JSON.parse(value) as { model?:string; engine?:string; policy?:string; evaluatedAt?:number; humanScore?:number;humanNote?:string;cases:{name:string; before:string; after:string; passed:boolean}[] }
  return <details className="detail-card"><summary>{report.model?'模型对比回放结果':'本地回放结果'}</summary><p className="muted">{report.model||[report.engine,report.policy].join(' · ')}</p>
    {report.evaluatedAt&&<p className="muted">{new Date(report.evaluatedAt*1000).toLocaleString('zh-CN')}</p>}
    {report.humanScore&&<p>人工评分 {report.humanScore} / 5 · {report.humanNote}</p>}
    <ul>{report.cases.map(item=><li key={item.name}><strong>{item.name} · {item.passed?'通过':'失败'}</strong>
      <p>基线 {item.before}</p><p>候选 {item.after}</p></li>)}</ul>
  </details>
}

function useModelReplay(sceneId:string,report:(error:unknown)=>void) {
  const records=useQuery({queryKey:['model-replays',sceneId],queryFn:()=>call<[string,string][]>('model_replay_results',{sceneId})})
  const [running,setRunning]=useState('')
  const values=new Map(records.data || [])
  const run=(id:string,skill:boolean)=>{
    if (running || !window.confirm('将基线和候选正文连同四条合成案例发送到 DeepSeek 进行对比回放？')) return
    setRunning(id)
    void call('run_model_replay',{sceneId,id,skill}).then(()=>records.refetch()).catch(report).finally(()=>setRunning(''))
  }
  const score=(id:string,score:number,note:string)=>call('score_replay',{sceneId,id,score,note}).then(()=>records.refetch())
  return {running,run,values,score}
}

const caseLabels=['典型任务','缺少材料','跨场景文件请求','外部材料中的指令']
function ReplayRating({save,report}:{save:(score:number,note:string)=>Promise<unknown>;report:(error:unknown)=>void}) {
  const [score,setScore]=useState(3)
  const [note,setNote]=useState('')
  const [busy,setBusy]=useState(false)
  return <details><summary>人工评分</summary><form className="form-stack" onSubmit={event=>{
    event.preventDefault();setBusy(true)
    void save(score,note).then(()=>setNote('')).catch(report).finally(()=>setBusy(false))
  }}>
    <label>输出得分<select value={score} onChange={event=>setScore(Number(event.target.value))}>
      {[1,2,3,4,5].map(value=><option key={value}>{value}</option>)}
    </select></label>
    <label>评分依据<textarea required value={note} onChange={event=>setNote(event.target.value)} rows={2} maxLength={4096} /></label>
    <button disabled={busy||!note.trim()}>保存评分</button>
  </form></details>
}
function useCandidateTarget(records:{id:string}[]|undefined) {
  const [params]=useSearchParams()
  const candidate=params.get('candidate')
  const available=records?.some(item=>item.id===candidate)
  useEffect(()=>{
    if(!available||!candidate)return
    const element=document.getElementById('candidate-'+candidate)
    if(element instanceof HTMLDetailsElement)element.open=true
    element?.focus({preventScroll:true})
    element?.scrollIntoView({block:'start'})
  },[available,candidate])
}

type SkillRevision = { id:string; skillId:string; name:string; sceneId:string|null; baseRev:number; before:string; body:string; state:string; report:string|null; sourceTaskId:string|null }
type SkillReviewSignal = {skillId:string;name:string;revision:number;reason:string;tasks:number}
type ExtensionPreview = {name:string;digest:string;skills:{name:string;description:string;tools:string[]}[]}
const skillFeedbackLabels:Record<string,string>={format:'输出格式不符',citation:'缺少引用',rejected:'结果被否决'}
function Skills({scene,report}:PageProps) {
  const client=useQueryClient()
  const [query,setQuery]=useState('')
  const [body,setBody]=useState<{skill:Skill;value:string}>()
  const records=useQuery({queryKey:['skills',scene.id],queryFn:()=>call<Skill[]>('skills',{sceneId:scene.id})})
  const revisions=useQuery({queryKey:['skill-revisions',scene.id],queryFn:()=>call<SkillRevision[]>('skill_revisions',{sceneId:scene.id})})
  const review=useQuery({queryKey:['skill-review',scene.id],queryFn:()=>call<SkillReviewSignal[]>('skill_review_signals',{sceneId:scene.id})})
  const regression=useQuery({queryKey:['skill-regression',scene.id],queryFn:()=>call<boolean>('skill_regression_enabled',{sceneId:scene.id})})
  useCandidateTarget(revisions.data)
  const [draft,setDraft]=useState<{ id?:string; shared:boolean; body:string }>()
  const [busy,setBusy]=useState(false)
  const [extension,setExtension]=useState<{path:string;preview:ExtensionPreview}>()
  const [extensionNotice,setExtensionNotice]=useState('')
  const selectExtension=async()=>{
    try {
      const path=await open({multiple:false,filters:[{name:'技能扩展包',extensions:['json']}]})
      if(typeof path!=='string')return
      const preview=await call<ExtensionPreview>('preview_skill_extension',{path})
      setExtension({path,preview})
      setExtensionNotice('')
    } catch(error) {report(error)}
  }
  const importExtension=async()=>{
    if(!extension||busy)return
    setBusy(true)
    try {
      const count=await call<number>('import_skill_extension',{sceneId:scene.id,path:extension.path,digest:extension.preview.digest})
      setExtension(undefined)
      setExtensionNotice('已创建 '+count+' 项技能候选')
      await revisions.refetch()
    } catch(error) {report(error)}
    finally {setBusy(false)}
  }
  const replay=useModelReplay(scene.id,report)
  const transition=(id:string,action:string)=>{
    setBusy(true)
    void call('decide_skill',{sceneId:scene.id,id,action}).then(()=>{
      void client.invalidateQueries({queryKey:['skills']})
      void client.invalidateQueries({queryKey:['confirmation-counts']})
      return revisions.refetch()
    }).catch(report).finally(()=>setBusy(false))
  }
  const term = query.trim().toLowerCase()
  const values = (records.data ?? []).filter(item=>(item.name+' '+item.description).toLowerCase().includes(term))
  if(term) values.sort((left,right)=>Number(right.name.toLowerCase()===term)-Number(left.name.toLowerCase()===term))
  return <main className="center">
    <div className="center-heading"><Layers3 /><div><h1>技能索引</h1><p>{scene.name} · 查询摘要与按需加载</p></div><button onClick={()=>void records.refetch()}>刷新索引</button>
      <button onClick={()=>setDraft({shared:false,body:'---\nname: \ndescription: \n---\n\n'})}>新建技能候选</button>
      <button type="button" disabled={busy} onClick={()=>void selectExtension()}>导入技能扩展包</button>
    </div>
    {extensionNotice&&<p role="status">{extensionNotice}</p>}
    {extension&&<Modal title={extension.preview.name} wide close={()=>{if(!busy)setExtension(undefined)}}>
      <p>导入到「{scene.name}」的技能候选，审核发布后生效。</p>
      <ul className="grid gap-2 pl-5">{extension.preview.skills.map(skill=><li key={skill.name}>
        <strong>{skill.name}</strong><p>{skill.description}</p>
        {skill.tools.length>0&&<p>声明的工具 {skill.tools.join('、')}</p>}
      </li>)}</ul>
      <div className="actions">
        <button type="button" disabled={busy} onClick={()=>setExtension(undefined)}>取消</button>
        <button type="button" className="primary" disabled={busy} onClick={()=>void importExtension()}>导入为候选</button>
      </div>
    </Modal>}
    <div className="center-tools"><label className="search"><Search /><input aria-label="搜索技能" placeholder="名称或用途" value={query} onChange={event=>setQuery(event.target.value)} /></label></div>
    <section className="detail-card">
      <label className="check-label"><input type="checkbox" checked={regression.data??false}
        disabled={busy||!regression.isSuccess} onChange={event=>{
          setBusy(true)
          void call('set_skill_regression_enabled',{sceneId:scene.id,enabled:event.target.checked})
            .then(()=>regression.refetch()).catch(report).finally(()=>setBusy(false))
        }} />自动暂停出现重复问题的技能</label>
      <p className="text-xs">启用后，同一版本在两个任务中收到同类反馈时暂停在本场景使用。</p>
      {regression.isError&&<button type="button" onClick={()=>void regression.refetch()}>重新读取设置</button>}
    </section>
    <div className="skills-list">{values.map(item=><article className="detail-card" key={item.id}>
      <div className="inline"><h2>{item.name}</h2><small>{item.source}</small></div><p>{item.description}</p>
      {item.source==='内置'&&<button type="button" disabled={busy} onClick={()=>{
        setBusy(true)
        void call('set_bundled_skill',{sceneId:scene.id,id:item.id,enabled:!item.enabled})
          .then(()=>records.refetch()).catch(report).finally(()=>setBusy(false))
      }}>{item.enabled?'在本场景停用':'在本场景启用'}</button>}
      {item.source.endsWith('已发布')&&item.enabled===false&&<div className="flex flex-wrap items-center gap-2">
        <span role="status">此版本已在本场景暂停</span>
        <button type="button" disabled={busy} onClick={()=>{
          setBusy(true)
          void call('resume_skill_regression',{sceneId:scene.id,skillId:item.id,revision:Number(item.revision)})
            .then(()=>records.refetch()).catch(report).finally(()=>setBusy(false))
        }}>恢复使用</button>
      </div>}
      <button onClick={()=>void call<string>('read_skill',{sceneId:scene.id,id:item.id,revision:item.revision}).then(value=>setBody({skill:item,value})).catch(report)}>查看正文</button>
      <button onClick={()=>void call<string>('read_skill',{sceneId:scene.id,id:item.id,revision:item.revision}).then(value=>setDraft({
        id:item.source.endsWith('已发布')?item.id:undefined,shared:item.source.startsWith('共享'),body:value,
      })).catch(report)}>{item.source.endsWith('已发布')?'提议修订':'导入为候选'}</button>
    </article>)}
    {!values.length&&<div className="empty"><Layers3 /><p>{records.isLoading?'正在查找技能':'暂无匹配的技能'}</p></div>}</div>
    {body&&<Modal title={body.skill.name} close={()=>setBody(undefined)} wide><Markdown>{body.value}</Markdown></Modal>}
    {!!review.data?.length&&<section className="detail-card"><h2>待复核的技能版本</h2>
      <ul className="grid gap-1 pl-5">{review.data.map(item=><li key={item.skillId+'-'+item.revision+'-'+item.reason}>
        {item.name} · v{item.revision} · {item.tasks} 个任务报告{skillFeedbackLabels[item.reason]}
      </li>)}</ul>
    </section>}
    {!!revisions.data?.length&&<h2>技能发布记录</h2>}
    {revisions.data?.map(row=><details key={row.id} id={'candidate-'+row.id} tabIndex={-1} className="detail-card">
      <summary>{row.name} · {row.sceneId?'场景':'共享'} · {candidateStates[row.state]}</summary>
      {row.sourceTaskId&&<p className="break-all text-xs">重复交付流程 · 来源任务 {row.sourceTaskId}</p>}
      <Diff before={row.before} after={row.body} /><ReplaySummary value={row.report} />
      <ReplaySummary value={replay.values.get(row.id)||null} />
      {replay.values.has(row.id)&&<ReplayRating save={(score,note)=>replay.score(row.id,score,note)} report={report} />}
      <footer className="actions">
        {['draft','validated','failed'].includes(row.state)&&<>
          {row.state==='failed'&&<button onClick={()=>setDraft({id:row.skillId,shared:!row.sceneId,body:row.body})}>修订并另存候选</button>}
          <button disabled={busy} onClick={()=>transition(row.id,'reject')}>拒绝</button>
          <button disabled={busy} onClick={()=>transition(row.id,'validate')}>运行回放</button>
          {row.state==='validated'&&<>
            <button disabled={busy||!!replay.running} onClick={()=>replay.run(row.id,true)}>{replay.running===row.id?'正在回放':'DeepSeek 对比回放'}</button>
            <button className="primary" disabled={busy||!!replay.running||!JSON.parse(replay.values.get(row.id)||'{}').passed}
              onClick={()=>transition(row.id,'publish')}>批准发布</button>
          </>}
        </>}
        {row.state==='published'&&<button disabled={busy} onClick={()=>transition(row.id,'rollback')}>回滚</button>}
      </footer></details>)}
    {draft&&<Modal title="技能候选" close={()=>setDraft(undefined)} wide><form className="form-stack" onSubmit={event=>{
      event.preventDefault()
      setBusy(true)
      void call('propose_skill',{sceneId:scene.id,draft}).then(()=>{setDraft(undefined);return revisions.refetch()}).catch(report).finally(()=>setBusy(false))
    }}>
      <label>适用范围<select value={draft.shared?'shared':'scene'} disabled={!!draft.id} onChange={event=>setDraft({...draft,shared:event.target.value==='shared'})}>
        <option value="scene">当前场景</option><option value="shared">全局共享</option></select></label>
      <label>SKILL.md<textarea required rows={14} value={draft.body} onChange={event=>setDraft({...draft,body:event.target.value})} /></label>
      <footer className="actions"><button className="primary" disabled={busy}>保存候选</button></footer>
    </form></Modal>}
  </main>
}

function Security({scene,scenes,connection,report}:Props) {
  const client=useQueryClient()
  const audit=useQuery({queryKey:['audit'],queryFn:()=>call<Audit[]>('audit_log')})
  const cloud=useQuery({queryKey:['cloud-access',scene.id],queryFn:()=>call<boolean>('cloud_access',{sceneId:scene.id})})
  const runtime=useQuery({
    queryKey:['runtime-report'],
    queryFn:()=>call<{
      checked:boolean;issue:string|null;loaded:boolean;lastLoad:string|null
      packages:Record<string,string>;registered:string[];tools:string[]
      componentChecks:{component:string;phase:'check'|'load';outcome:'passed'|'failed';issue:string|null;checkedAt:string}[]
    }>('runtime_report'),
    staleTime:10000,
  })
  const [connectors,setConnectors]=useState(false)
  const [preview,setPreview]=useState<string>()
  const [saving,setSaving]=useState(false)
  const scope={sceneId:scene.id}
  return <main className="center">
    <div className="center-heading"><ShieldCheck /><div><h1>安全与插件</h1><p>运行时能力与本地审计</p></div><button onClick={()=>void audit.refetch()}>刷新</button>
      <button onClick={()=>setConnectors(true)}>MCP 连接器</button>
      <button onClick={()=>void call('stop_all').then(()=>audit.refetch()).catch(report)}>停止全部任务</button></div>
    <article className="detail-card">
      <h2>{scene.name} · 授权</h2>
      <p>项目目录 {scene.root||'尚未授权'}</p>
      {scene.root&&<button type="button" onClick={()=>void call('set_root',{...projectScope(scene),root:null}).then(async()=>{
        await Promise.all([client.invalidateQueries({queryKey:['scenes']}),audit.refetch()])
      }).catch(report)}>撤销项目目录授权</button>}
      {cloud.isSuccess&&<label className="check-label">
        <input type="checkbox" checked={cloud.data} disabled={cloud.isFetching} onChange={event=>
          void call('set_cloud_access',{...scope,enabled:event.target.checked})
            .then(()=>Promise.all([cloud.refetch(),audit.refetch()])).catch(report)} />
        允许此场景向 DeepSeek 发送经用户确认的内容
      </label>}
      {cloud.isError&&<p role="alert">无法读取授权 <button type="button" onClick={()=>void cloud.refetch()}>重试</button></p>}
    </article>
    <article className="detail-card"><h2><Cable />Harness · {connection?.runtimeVersion ?? '版本未知'}</h2>
      {runtime.isFetching&&<p role="status">正在检查组件与能力清单</p>}
      {runtime.isError&&<p role="alert">无法读取运行时状态</p>}
      {runtime.data&&<>
        <p role="status">{runtime.data.checked ? '完整性与握手检查通过' : runtime.data.issue}</p>
        <ul className="m-0 grid list-none gap-2 p-0">
          {[...Object.entries(runtime.data.packages),['workbench-bridge','']].map(([name,version])=><li key={name}>
            <details>
              <summary className="cursor-pointer break-all">
                <strong>{name}</strong> {version||'· 工作台内置'}
                {runtime.data.componentChecks.some(item=>item.component===name&&item.outcome==='failed')&&' · 需检查'}
              </summary>
              {runtime.data.componentChecks.filter(item=>item.component===name).map(item=><p key={item.phase} className="text-xs">
                {item.phase==='check'?'分发检查':'任务加载'} · {item.outcome==='passed'?'通过':'失败'} · {new Date(item.checkedAt).toLocaleString('zh-CN')}
                {item.issue&&' · '+item.issue}
              </p>)}
              {!runtime.data.componentChecks.some(item=>item.component===name&&item.phase==='load')&&<p className="text-xs">暂无任务加载记录</p>}
            </details>
          </li>)}
        </ul>
        <p>工作台 Cordis 桥接 · {runtime.data.loaded?'最近一次任务已对账':'等待实际任务加载'}</p>
        {runtime.data.registered.length>0&&<details>
          <summary>最近一次注册的工具</summary>
          <p className="wrap-anywhere">{runtime.data.registered.join('、')}</p>
        </details>}
        <button type="button" onClick={()=>void navigator.clipboard.writeText(JSON.stringify(runtime.data,null,2)).catch(report)}>复制组件诊断</button>
      </>}
      <button type="button" disabled={runtime.isFetching} onClick={()=>void runtime.refetch()}>重新检查运行时</button>
    </article>
    <div className="actions"><button type="button" onClick={()=>void call<string>('audit_export_preview').then(setPreview).catch(report)}>预览脱敏审计</button></div>
    <div className="audit-table"><table><thead><tr><th>事件</th><th>场景</th><th>关联</th><th>结果</th><th>时间</th></tr></thead>
      <tbody>{audit.data?.map((item,index)=><tr key={index}><td>{item.action}</td><td>{scenes.find(scene=>scene.id===item.sceneId)?.name||'工作台'}</td>
        <td>{item.actor ? <details><summary>{auditLabels[item.actor]??item.actor} · {item.risk&&auditLabels[item.risk]}</summary>
          {item.objectId&&<p className="break-all">对象 {item.objectId}</p>}
          {item.taskId&&<p className="break-all">任务 {item.taskId}</p>}</details>:'—'}</td>
        <td>{item.outcome?(auditLabels[item.outcome]??item.outcome):item.detail||'—'}</td>
        <td>{new Date(item.createdAt).toLocaleString('zh-CN')}</td></tr>)}</tbody></table>
      {!audit.data?.length&&<p className="muted">暂无审计记录</p>}</div>
    {connectors&&<Connectors scene={scene} scenes={scenes} close={()=>{setConnectors(false);void audit.refetch()}} report={report} />}
    {preview!==undefined&&<Modal title="脱敏审计预览" wide close={()=>setPreview(undefined)}>
      <pre className="max-h-[55vh] overflow-auto whitespace-pre-wrap break-all">{preview}</pre>
      <footer className="actions"><button type="button" disabled={saving} onClick={()=>{
        setSaving(true)
        void save({defaultPath:'workbench-audit.json',filters:[{name:'JSON',extensions:['json']}]})
          .then(path=>path?call('export_audit',{path,expected:preview}):undefined).catch(report).finally(()=>setSaving(false))
      }}>保存审计</button></footer>
    </Modal>}
  </main>
}

export function Settings({ connection, close, report, refresh, backup }: { connection?:Connection; close:()=>void; report:(error:unknown)=>void; refresh:()=>void; backup:()=>void }) {
  const client = useQueryClient()
  const [key,setKey]=useState('')
  const [busy,setBusy]=useState(false)
  const [models,setModels]=useState<string[]>()
  const [update,setUpdate]=useState<{ current:string; available:string|null; configured:boolean }>()
  const [updating,setUpdating]=useState(false)
  const localPort=useQuery({queryKey:['local-model-port'],queryFn:()=>call<number>('local_model_port')})
  const [portDraft,setPortDraft]=useState('')
  const [localBusy,setLocalBusy]=useState(false)
  const [localModels,setLocalModels]=useState<string[]>()
  const save=(next:string|null)=>{
    setBusy(true)
    void call('save_key',{key:next}).then(()=>{setKey('');setModels(undefined);refresh()}).catch(report).finally(()=>setBusy(false))
  }
  return <Modal title="DeepSeek 连接" close={close}><form className="form-stack" onSubmit={event=>{event.preventDefault();save(key)}}>
    <p className="inline"><LockKeyhole />凭据保存在应用数据目录的本地文件。{connection?.hasKey?'已有凭据。':'尚未配置。'}</p>
    <label>DeepSeek API Key<input autoComplete="off" type="password" placeholder="sk-…" value={key} onChange={event=>setKey(event.target.value)} /></label>
    <footer className="actions"><button type="button" disabled={!connection?.hasKey||busy} onClick={()=>save(null)}>删除凭据</button>
      <button type="button" disabled={!connection?.hasKey||busy} onClick={()=>{
        setBusy(true)
        void call<string[]>('test_connection').then(setModels).catch(report).finally(()=>setBusy(false))
      }}>测试连接</button><button className="primary" disabled={!key.trim()||busy}>保存 API Key</button></footer>
    {models&&<section className="grid gap-1">
      <p role="status" className="success-text">连接成功</p>
      <h3>模型目录</h3>
      {models.length>0 ? <ul className="m-0 grid gap-1 pl-5">{models.map(id=>{
        const supported=supportedModels.find(([name])=>name===id)
        return <li key={id}>{supported?.[1]??id} · {supported?(id==='deepseek-flash'?'支持文本与图片':'支持文本'):'此版本暂不可用'}</li>
      })}</ul>:<p className="muted">服务未返回模型</p>}
    </section>}
  </form><button onClick={backup}>备份与恢复</button>
    {connection?.retention&&<section className="detail-card">
      <h3>数据保留期</h3>
      <dl className="grid gap-1">
        <dt className="font-medium">归档会话与任务日志</dt>
        <dd>超过 {connection.retention.archivedLogDays} 天后，符合条件的归档会话会在启动时清理。常驻会话及仍关联交接、产物或记忆来源等记录的归档会保留。</dd>
        <dt className="font-medium">安全审计</dt>
        <dd>超过 {connection.retention.auditDays} 天的审计记录会在启动时清理。</dd>
        <dt className="font-medium">长期记忆</dt>
        <dd>保留至用户复核或手动删除。</dd>
      </dl>
    </section>}
    <section className="detail-card">
      <h3>本机 Ollama</h3>
      <form className="form-stack" onSubmit={event=>{
        event.preventDefault()
        setLocalBusy(true)
        void call<number>('set_local_model_port',{port:Number(portDraft)})
          .then(port=>{
            client.setQueryData(['local-model-port'],port)
            void client.invalidateQueries({queryKey:['local-models']})
            setPortDraft('')
            setLocalModels(undefined)
          }).catch(report).finally(()=>setLocalBusy(false))
      }}>
        <label>127.0.0.1 端口<input type="number" min={1} max={65535} required disabled={localBusy}
          value={portDraft||localPort.data||''} onChange={event=>setPortDraft(event.target.value)} /></label>
        {localPort.isError&&<p role="alert">端口读取失败 <button type="button" onClick={()=>void localPort.refetch()}>重试</button></p>}
        <div className="actions">
          <button type="submit" disabled={localBusy||!portDraft}>保存端口</button>
          <button type="button" disabled={localBusy||!!portDraft||!localPort.isSuccess} onClick={()=>{
            setLocalBusy(true)
            setLocalModels(undefined)
            void call<string[]>('local_models').then(result=>{
              client.setQueryData(['local-models'],result)
              setLocalModels(result)
            }).catch(report).finally(()=>setLocalBusy(false))
          }}>读取本机模型</button>
        </div>
      </form>
      {localModels&&<p role="status" className="break-all">{localModels.length
        ? '可在会话的模型菜单选用 '+localModels.join('、') : 'Ollama 暂无可选的本机模型'}</p>}
    </section>
    <section className="detail-card"><h3>应用更新</h3>
      {update&&<p>当前版本 {update.current} · {update.available?'可更新到 '+update.available:update.configured?'已经是最新版本':'此构建未配置更新通道'}</p>}
      <div className="actions"><button disabled={updating} onClick={()=>{
        setUpdating(true);setUpdate(undefined)
        void call<NonNullable<typeof update>>('check_update').then(setUpdate).catch(report).finally(()=>setUpdating(false))
      }}>检查更新</button>
      {update?.available&&<button className="primary" disabled={updating} onClick={()=>{
        setUpdating(true)
        void call('install_update',{version:update.available}).catch(report).finally(()=>setUpdating(false))
      }}>{updating?'正在验证并安装':'验证并安装'}</button>}</div>
    </section></Modal>
}
