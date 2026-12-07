import { lazy, Suspense, useState } from 'react'
import { ArrowDownToLine, FileText, X } from 'lucide-react'
import { Modal, IconButton } from './components'
import { call, projectScope, type Scene, type TextFile } from './api'

const SourceEditor = lazy(() => import('./SourceEditor'))
export type DocumentTab = TextFile & { original:string }

export function Editor({ scene, tabs, selected, select, update, close, closeTab, report }: {
  scene:Scene; tabs:DocumentTab[]; selected:string; select:(path:string)=>void;
  update:(file:DocumentTab)=>void; close:()=>void; closeTab:(path:string)=>void; report:(error:unknown)=>void
}) {
  const [saving, setSaving] = useState(false)
  const active = tabs.find(file => file.path === selected)
  if (!active) return null
  const dirty = active.body !== active.original
  const save = () => {
    if (!dirty || saving) return
    setSaving(true)
    void call<TextFile>('save_file',{ ...projectScope(scene),path:active.path,body:active.body,baseline:active.baseline })
      .then(file=>update({...file,original:file.body})).catch(report).finally(()=>setSaving(false))
  }
  return <Modal title="文件编辑器" close={close} wide>
    <div className="editor" onKeyDown={event=>{
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase()==='s') { event.preventDefault(); save() }
    }}>
      <div className="editor-tabs">{tabs.map(file=><div key={file.path} className={file.path===selected?'selected':''}>
        <button onClick={()=>select(file.path)}><FileText />{file.path.split('/').at(-1)}{file.body!==file.original && <span className="dot amber" />}</button>
        <IconButton name={'关闭 ' + file.path} onClick={()=>closeTab(file.path)}><X /></IconButton>
      </div>)}</div>
      <Suspense fallback={<p className="muted">正在加载编辑器</p>}>
        <SourceEditor key={active.path} file={active} onChange={body=>update({...active,body})} />
      </Suspense>
      <footer className="editor-foot"><span>{dirty ? '未保存' : '已保存'} · UTF-8</span>
        <button className="primary" onClick={save} disabled={!dirty || saving}><ArrowDownToLine />保存 · Ctrl+S</button></footer>
    </div>
  </Modal>
}
