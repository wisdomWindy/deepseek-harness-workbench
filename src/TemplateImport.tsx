import { useState } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { call, templates, type Scene } from './api'
import { Modal } from './components'

type Template = {
  path:string; digest:string; name:string; template:string; identity:string; handoff:string;
  memories:{ title:string; body:string; scope:string }[]; references:string[]
}

export function TemplateImport({close,report,created}:{close:()=>void;report:(error:unknown)=>void;created:(scene:Scene)=>void}) {
  const [folder,setFolder]=useState('')
  const [items,setItems]=useState<Template[]>([])
  const [selected,select]=useState(0)
  const [busy,setBusy]=useState(false)
  const item=items[selected]

  async function choose() {
    setBusy(true)
    try {
      const path=await open({directory:true,multiple:false})
      if (typeof path!=='string') return
      setItems([])
      const list=await call<Template[]>('inspect_templates',{folder:path})
      setFolder(path)
      setItems(list)
      select(0)
    } catch(error) { report(error) }
    finally { setBusy(false) }
  }

  return <Modal title="导入淋雨家场景模板" close={close} wide>
    <p className="muted">选择上游仓库目录或场景模板目录。导入会创建独立场景与会话，项目目录由你重新授权。</p>
    <button disabled={busy} onClick={()=>void choose()}>选择目录并预览</button>
    {!!items.length&&<label>场景<select aria-label="待导入场景" value={selected} onChange={event=>select(Number(event.target.value))}>
      {items.map((entry,index)=><option key={entry.digest} value={index}>{entry.name} · {entry.path}</option>)}
    </select></label>}
    {item&&<>
      <p>布局 · {templates.find(entry=>entry.id===item.template)?.name}</p>
      <details open className="detail-card"><summary>身份卡</summary><pre className="path-text">{item.identity}</pre></details>
      {item.handoff&&<details className="detail-card"><summary>当前交接</summary><pre className="path-text">{item.handoff}</pre></details>}
      {item.memories.map((memory,index)=><details className="detail-card" key={index}><summary>{memory.title} · 待启用</summary><pre className="path-text">{memory.body}</pre></details>)}
      {!!item.references.length&&<details className="detail-card"><summary>待重新绑定的引用</summary><pre className="path-text">{item.references.join('\n\n')}</pre></details>}
      <footer className="actions"><button className="primary" disabled={busy} onClick={()=>{
        setBusy(true)
        void call<Scene>('import_template',{folder,path:item.path,digest:item.digest}).then(created).catch(report).finally(()=>setBusy(false))
      }}>确认导入</button></footer>
    </>}
  </Modal>
}
