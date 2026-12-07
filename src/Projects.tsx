import { useInfiniteQuery, useQuery } from '@tanstack/react-query'
import { FolderPlus } from 'lucide-react'
import { call, projectScope, type ArtifactPage, type Project, type Scene } from './api'
import { Markdown, Modal } from './components'

export function Projects({scene,close,report,choose,updated}:{scene:Scene;close:()=>void;report:(error:unknown)=>void;choose:()=>Promise<void>;updated:(scene:Scene)=>void}) {
  const projects=useQuery({queryKey:['projects',scene.id],queryFn:()=>call<Project[]>('projects',{sceneId:scene.id})})
  const artifacts=useInfiniteQuery({
    queryKey:['project-artifacts',scene.id,scene.root],initialPageParam:null as number|null,
    queryFn:({pageParam})=>call<ArtifactPage>('project_artifacts',{...projectScope(scene),before:pageParam}),
    getNextPageParam:page=>page.next??undefined,
  })
  const operation=(id:string,operation:string)=>{
    void call<Scene>('select_project',{sceneId:scene.id,id,operation}).then(value=>{
      updated(value)
      return projects.refetch()
    }).catch(report)
  }
  return <Modal title={scene.name+' · 项目管理'} close={close}>
    <div className="actions">
      <button onClick={()=>void choose().then(()=>projects.refetch())}><FolderPlus />添加项目目录</button>
      {scene.root&&<button onClick={()=>void call<Scene>('set_root',{...projectScope(scene),root:null}).then(value=>{
        updated(value)
        return projects.refetch()
      }).catch(report)}>撤销目录授权</button>}
    </div>
    {projects.data?.map(project=><article className="detail-card" key={project.id}>
      <h3>{project.name}</h3><small className="path-text">{project.root}</small>
      <footer className="actions">{project.archived ? <button onClick={()=>operation(project.id,'restore')}>恢复项目</button> :
        <><button disabled={project.active||project.revoked} onClick={()=>operation(project.id,'open')}>
          {project.active?'当前项目':project.revoked?'目录授权已撤销':'切换到此项目'}</button>
          <button onClick={()=>operation(project.id,'archive')}>归档项目</button></>}</footer>
    </article>)}
    {!projects.data?.length&&<p className="muted">尚未添加项目</p>}
    <section className="grid gap-2"><h3>当前项目产物</h3>
      {artifacts.isError&&<button type="button" onClick={()=>void artifacts.refetch()}>重试读取产物</button>}
      {artifacts.data?.pages[0].items.length===0&&<p className="muted">暂无产物</p>}
      {artifacts.data?.pages.flatMap(page=>page.items).map(item=><details className="detail-card" key={item.taskId+item.name}>
        <summary>{item.name}</summary><Markdown>{item.body}</Markdown>
        <button type="button" onClick={()=>void navigator.clipboard.writeText(`${item.name} · 场景 ${scene.id} · 会话 ${item.sessionId} · 任务 ${item.taskId} · SHA-256 ${item.digest}`).catch(report)}>复制来源</button>
      </details>)}
      {artifacts.hasNextPage&&<button type="button" disabled={artifacts.isFetchingNextPage} onClick={()=>void artifacts.fetchNextPage()}>加载更多</button>}
    </section>
  </Modal>
}
