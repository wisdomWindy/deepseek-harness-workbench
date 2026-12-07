import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Cable, Plus } from 'lucide-react'
import { call, type Scene } from './api'
import { Modal } from './components'

type Connector = { id:string; name:string; endpoint:string; program?:string|null; args?:string[]; scenes:string[]; tools:string[] }

export function Connectors({scene,scenes,close,report}:{scene:Scene;scenes:Scene[];close:()=>void;report:(error:unknown)=>void}) {
  const records=useQuery({queryKey:['mcp'],queryFn:()=>call<Connector[]>('mcp_connectors')})
  const [draft,setDraft]=useState<Connector>()
  const [names,setNames]=useState('')
  const [selected,setSelected]=useState<{entry:Connector;tool:string;arguments:string;confirmed:boolean}>()
  const [result,setResult]=useState('')
  const [active,setActive]=useState(false)
  const [tokenEditor,setTokenEditor]=useState<{id:string;name:string;value:string}>()
  const [tokenBusy,setTokenBusy]=useState(false)
  const updateToken=(token:string|null)=>{
    if(!tokenEditor||tokenBusy)return
    setTokenBusy(true)
    void call('set_connector_token',{id:tokenEditor.id,token})
      .then(()=>setTokenEditor(undefined)).catch(report).finally(()=>setTokenBusy(false))
  }
  const run=async ()=>{
    if (!selected?.confirmed || active) return
    setActive(true)
    try {
      const args:unknown=JSON.parse(selected.arguments)
      const result=await call('call_connector',{sceneId:scene.id,id:selected.entry.id,tool:selected.tool,arguments:args})
      setResult(JSON.stringify(result,null,2))
    } catch (error) { report(error) }
    finally { setActive(false) }
  }
  return <Modal title="MCP 连接器" close={close} wide>
    <div className="inline"><Cable />{scene.name}<button onClick={()=>{setNames('');setDraft({id:crypto.randomUUID(),name:'',endpoint:'',scenes:[scene.id],tools:[]})}}><Plus />添加连接器</button></div>
    {draft&&<form className="form-stack" onSubmit={event=>{
      event.preventDefault()
      void call('save_connector',{connector:{...draft,tools:names.split(',').map(name=>name.trim()).filter(Boolean)}}).then(()=>{setDraft(undefined);void records.refetch()}).catch(report)
    }}>
      <label>名称<input required value={draft.name} onChange={event=>setDraft({...draft,name:event.target.value})} /></label>
      <label>连接方式<select value={draft.program==null?'http':'stdio'} onChange={event=>setDraft({...draft,program:event.target.value==='stdio'?'':null})}>
        <option value="http">Streamable HTTP</option><option value="stdio">本地程序（标准输入输出）</option></select></label>
      {draft.program==null ? <label>服务端点<input required type="url" placeholder="https://… 或 http://127.0.0.1:端口/mcp" value={draft.endpoint} onChange={event=>setDraft({...draft,endpoint:event.target.value})} /></label>
        : <><label>可执行程序绝对路径<input required value={draft.program} onChange={event=>setDraft({...draft,program:event.target.value})} /></label>
          <label>启动参数（每行一项）<textarea rows={3} value={draft.args?.join('\n')||''} onChange={event=>setDraft({...draft,args:event.target.value.split('\n')})} /></label></>}
      <label>允许调用的工具名（用英文逗号分隔）<input value={names} onChange={event=>setNames(event.target.value)} /></label>
      <h3>授权场景</h3>
      <div className="selection-list">{scenes.map(item=><label key={item.id}><input type="checkbox" checked={draft.scenes.includes(item.id)}
        onChange={event=>setDraft({...draft,scenes:event.target.checked?[...draft.scenes,item.id]:draft.scenes.filter(id=>id!==item.id)})} />{item.name}</label>)}</div>
      <footer className="actions"><button type="button" onClick={()=>setDraft(undefined)}>取消</button><button className="primary">保存</button></footer>
    </form>}
    {records.data?.map(entry=><article className="detail-card" key={entry.id}>
      <h3>{entry.name}</h3><p className="muted">{entry.program||entry.endpoint}</p>
      <div className="actions">
        <button onClick={()=>{setNames(entry.tools.join(', '));setDraft(entry)}}>编辑授权</button>
        {!entry.program&&<button type="button" onClick={()=>setTokenEditor({id:entry.id,name:entry.name,value:''})}>设置访问令牌</button>}
        <button onClick={()=>{if(window.confirm('删除这个 MCP 配置？'))void call('remove_connector',{id:entry.id}).then(()=>{setSelected(undefined);void records.refetch()}).catch(report)}}>删除</button>
        <button disabled={!entry.scenes.includes(scene.id)||!entry.tools.length} onClick={()=>{setResult('');setSelected({entry,tool:entry.tools[0],arguments:'{}',confirmed:false})}}>调用工具</button>
      </div>
    </article>)}
    {tokenEditor&&<form className="detail-card form-stack" onSubmit={event=>{
      event.preventDefault()
      updateToken(tokenEditor.value)
    }}>
      <label>{tokenEditor.name} 的访问令牌<input type="password" autoComplete="new-password"
        value={tokenEditor.value} disabled={tokenBusy} maxLength={4096}
        onChange={event=>setTokenEditor({...tokenEditor,value:event.target.value})} /></label>
      <div className="actions">
        <button type="button" disabled={tokenBusy} onClick={()=>setTokenEditor(undefined)}>取消</button>
        <button type="button" disabled={tokenBusy} onClick={()=>updateToken(null)}>清除令牌</button>
        <button type="submit" disabled={tokenBusy||!tokenEditor.value.trim()}>保存令牌</button>
      </div>
    </form>}
    {selected&&<section className="detail-card form-stack">
      <label>工具<select value={selected.tool} onChange={event=>setSelected({...selected,tool:event.target.value,confirmed:false})}>
        {selected.entry.tools.map(name=><option key={name}>{name}</option>)}</select></label>
      <label>参数 JSON<textarea rows={5} value={selected.arguments} onChange={event=>setSelected({...selected,arguments:event.target.value,confirmed:false})} /></label>
      <label className="check-label"><input type="checkbox" checked={selected.confirmed} onChange={event=>setSelected({...selected,confirmed:event.target.checked})} />批准把这些参数发送到 {selected.entry.name}</label>
      <footer className="actions"><button className="primary" disabled={!selected.confirmed||active} onClick={()=>void run()}>确认调用</button></footer>
      {result&&<div className="diff"><div><header>工具结果</header><pre>{result}</pre></div></div>}
    </section>}
  </Modal>
}
