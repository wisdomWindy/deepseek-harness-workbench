import { useState } from 'react'
import { open, save } from '@tauri-apps/plugin-dialog'
import { call } from './api'
import { Modal } from './components'

type Mapping = {originalId:string;restoredId:string;name?:string;missingOwner?:boolean;missingProject?:boolean;source?:string|null}
type Preview = {
  digest:string;missingOwner:boolean
  artifacts:number;approvals:number;handoffs:number;tasks:number;toolSteps:number
  scenes:(Mapping&{name:string;restoredName:string;currentSessionId:string;sameName:boolean;sessions:number;memories:number})[]
  sessions:Mapping[];memories:Mapping[];projects:Mapping[]
}
export function Backup({close,report,restored}:{close:()=>void;report:(error:unknown)=>void;restored:()=>void}) {
  const [password,setPassword]=useState('')
  const [review,setReview]=useState<{path:string;preview:Preview}>()
  const [notice,setNotice]=useState('')
  const [busy,setBusy]=useState(false)
  const [visibleCount,setVisibleCount]=useState(30)
  const filters=[{name:'场景工作台加密备份',extensions:['zip']}]
  const action=async (kind:'export'|'inspect'|'restore')=>{
    setBusy(true)
    setNotice('')
    try {
      if (kind==='export') {
        const path=await save({defaultPath:'workbench-backup.zip',filters})
        if (path) { await call('export_backup',{path,password});setNotice('加密备份已保存');setPassword('') }
      } else if (kind==='inspect') {
        const path=await open({multiple:false,filters})
        if (typeof path==='string') {
          const preview=await call<Preview>('backup_details',{path,password})
          setReview({path,preview})
          setVisibleCount(30)
        }
      } else if (kind==='restore'&&review) {
        const count=await call<number>('restore_backup',{path:review.path,password,expected:review.preview.digest})
        setNotice('已恢复 '+count+' 个新场景')
        setReview(undefined);setPassword('');restored()
      }
    } catch (error) { report(error) }
    finally { setBusy(false) }
  }
  return <Modal title="备份与恢复" close={close}>
    <label className="form-stack">备份密码<input type="password" autoComplete="new-password" minLength={16} disabled={busy} placeholder="至少 16 个字符" value={password} onChange={event=>{setPassword(event.target.value);setReview(undefined)}} /></label>
    <p className="muted">备份包含场景、项目引用、记忆、会话历史和已保存的任务记录。恢复后请重新授权项目目录。核对已发生的操作后，可在常驻会话的任务详情中从检查点继续。</p>
    {review&&<section className="detail-card"><h3>待恢复场景</h3><ul className="m-0 grid gap-2 pl-5">
      {review.preview.scenes.slice(0,visibleCount).map(item=><li key={item.originalId}>
        <strong>{item.restoredName}</strong><p>来源 {item.name} · {item.sessions} 条会话 · {item.memories} 条场景记忆</p>
        <p className="break-all text-xs">{item.originalId} → {item.restoredId}</p>
        <p className="break-all text-xs">新常驻会话 {item.currentSessionId}</p>
        {item.sameName&&<p>本机存在同名场景。恢复为独立副本。</p>}
      </li>)}</ul>
      {review.preview.missingOwner&&<p role="alert">备份包含缺少所属场景的对象，请选择完整备份。</p>}
      <p>任务详情 {review.preview.tasks} · 工具步骤 {review.preview.toolSteps} · 产物 {review.preview.artifacts} · 历史审批 {review.preview.approvals} · 交接版本 {review.preview.handoffs}</p>
      {([
        ['会话标识',review.preview.sessions],['记忆标识',review.preview.memories],['项目标识',review.preview.projects],
      ] as const).map(([label,items])=><details key={label}>
        <summary>{label} · {items.length}</summary>
        <ul className="grid gap-1 pl-5">
          {items.slice(0,visibleCount).map(item=><li key={item.originalId} className="break-all">
            {item.name&&<strong>{item.name} </strong>}
            <span>{item.originalId} → {item.restoredId}</span>
            {item.source&&<p className="text-xs">来源 {item.source}</p>}
            {item.missingOwner&&<p>缺少所属场景</p>}
            {item.missingProject&&<p>缺少项目引用，恢复后需重新关联。</p>}
          </li>)}
        </ul>
      </details>)}
      {Math.max(review.preview.scenes.length,review.preview.sessions.length,review.preview.memories.length,review.preview.projects.length)>visibleCount&&
        <button type="button" onClick={()=>setVisibleCount(count=>count+30)}>显示更多对象</button>}
    </section>}
    {notice&&<p className="success-text">{notice}</p>}
    <footer className="actions">
      <button disabled={busy||password.length<16} onClick={()=>void action('export')}>导出加密备份</button>
      <button disabled={busy||password.length<16} onClick={()=>void action('inspect')}>预览备份</button>
      {review&&<button className="primary" disabled={busy||review.preview.missingOwner} onClick={()=>void action('restore')}>确认恢复</button>}
    </footer>
  </Modal>
}
