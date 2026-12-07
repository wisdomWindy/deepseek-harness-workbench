import { useState } from 'react'
import { call, formatError, type ListedScene } from './api'
import { Modal } from './components'

export function SceneManager({scenes,close,choose,refresh,report}:{
  scenes:ListedScene[]; close:()=>void; choose:(id:string)=>void
  refresh:()=>Promise<void>; report:(reason:unknown)=>void
}) {
  const [busy,setBusy]=useState(false)
  const [error,setError]=useState('')
  const [toDelete,setToDelete]=useState<ListedScene>()
  const active=scenes.filter(scene=>!scene.archived)
  const archived=scenes.filter(scene=>scene.archived)

  async function run(action:()=>Promise<unknown>) {
    if(busy)return
    setBusy(true)
    setError('')
    try {
      await action()
      await refresh()
    } catch (reason) {
      setError(formatError(reason))
    } finally {
      setBusy(false)
    }
  }

  if(toDelete)return <Modal title={'删除 '+toDelete.name} close={()=>{if(!busy)setToDelete(undefined)}}>
    <p>将删除该场景的会话与附件、任务产物、私有记忆、技能、项目授权，以及与其他场景的派单记录。磁盘上的项目文件和共享资料仍可使用。</p>
    {error&&<p role="alert" className="error-text">{error}</p>}
    <footer className="actions">
      <button type="button" disabled={busy} onClick={()=>setToDelete(undefined)}>取消</button>
      <button type="button" disabled={busy} className="error-text" onClick={()=>void run(async()=>{
        const clean=await call<boolean>('delete_scene',{sceneId:toDelete.id})
        setToDelete(undefined)
        if(!clean)report('场景已删除。部分本地缓存将在下次启动时继续清理。')
      })}>确认删除</button>
    </footer>
  </Modal>

  return <Modal title="场景归档管理" close={close}>
    {error&&<p role="alert" className="error-text">{error}</p>}
    <h3>活动场景</h3>
    {!active.length&&<p className="muted">暂无活动场景</p>}
    <ul className="m-0 grid list-none gap-2 p-0">{active.map(scene=>
      <li key={scene.id} className="grid gap-2 rounded-md border border-[var(--border)] p-2">
        <button type="button" className="justify-self-start" onClick={()=>choose(scene.id)}>{scene.name}</button>
        <div className="flex flex-wrap gap-2">
          <button type="button" disabled={busy}
            onClick={()=>void run(()=>call('archive_scene',{sceneId:scene.id,archived:true}))}>归档</button>
        </div>
      </li>)}</ul>
    {!!archived.length&&<><h3>已归档场景</h3>
      <ul className="m-0 grid list-none gap-2 p-0">{archived.map(scene=>
        <li key={scene.id} className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-[var(--border)] p-2">
          <button type="button" onClick={()=>choose(scene.id)}>{scene.name}</button>
          <div className="flex gap-2">
            <button type="button" disabled={busy}
              onClick={()=>void run(()=>call('archive_scene',{sceneId:scene.id,archived:false}))}>还原</button>
            <button type="button" disabled={busy} onClick={()=>{setError('');setToDelete(scene)}}>删除</button>
          </div>
        </li>)}</ul></>}
  </Modal>
}
