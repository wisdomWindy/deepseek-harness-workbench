import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import * as Dialog from '@radix-ui/react-dialog'
import { useQuery } from '@tanstack/react-query'
import { FileText, Folder, FolderOpen, Monitor, X, ArrowUpRight, RefreshCw, Network, LayoutGrid, Maximize2, Minimize2 } from 'lucide-react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { call, projectScope, type FileEntry, type ProjectPresentation, type Scene, type TextFile } from './api'

export function IconButton({ name, children, onClick, disabled }: { name:string; children:ReactNode; onClick:()=>void; disabled?:boolean }) {
  return <button type="button" className="icon-button" aria-label={name} title={name} onClick={onClick} disabled={disabled}>{children}</button>
}

export function Modal({ title, children, close, wide }: { title:string; children:ReactNode; close:()=>void; wide?:boolean }) {
  return <Dialog.Root open onOpenChange={open => { if (!open) close() }}>
    <Dialog.Portal><Dialog.Overlay className="modal-overlay" />
      <Dialog.Content className={wide ? 'modal modal-wide' : 'modal'} aria-describedby={undefined}>
        <div className="modal-head"><Dialog.Title>{title}</Dialog.Title><Dialog.Close className="icon-button" aria-label="关闭"><X /></Dialog.Close></div>
        <div className="modal-body">{children}</div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
}

export function Markdown({ children }: { children:string }) {
  return <div className="markdown"><ReactMarkdown remarkPlugins={[remarkGfm]}
    components={{ img:({alt}) => <span>{alt}</span>, a:({children}) => <span className="markdown-link">{children}</span> }}>
    {children}
  </ReactMarkdown></div>
}

export function Panel({ id, title, icon, children, actions, expanded, toggle }: {
  id:string; title:string; icon?:ReactNode; children:ReactNode; actions?:ReactNode; expanded?:string; toggle?:()=>void
}) {
  return <section className={'panel panel-' + id} data-expanded={expanded === id}>
    <header className="panel-head"><h2>{icon}{title}</h2><div className="inline">{actions}
      {toggle && <IconButton name={expanded === id ? '还原面板' : '展开' + title} onClick={toggle}>{expanded === id ? <Minimize2 /> : <Maximize2 />}</IconButton>}
    </div></header>{children}
  </section>
}

export function Files({ scene, files, path, setPath, openFile }: {
  scene:Scene; files:FileEntry[]; path:string; setPath:(path:string)=>void; openFile:(path:string)=>void
}) {
  if (!scene.root) return <div className="empty panel-empty"><FolderOpen /><p>请在会话中选择工作目录</p></div>
  const crumbs = path.split('/').filter(Boolean)
  return <><div className="file-path"><button onClick={() => setPath('')} title={scene.root}><FolderOpen />{scene.root.replace(/^\\\\\?\\/, '').split(/[\\/]/).filter(Boolean).at(-1)}</button>
    {crumbs.map((part,index) => <button key={index} onClick={() => setPath(crumbs.slice(0,index+1).join('/'))}>/ {part}</button>)}</div>
    <div className="file-list">{files.map(file => <button key={file.path} onClick={() => file.directory ? setPath(file.path) : openFile(file.path)}>
      {file.directory ? <Folder /> : <FileText />}<span>{file.name}</span><small>{file.directory ? '目录' : file.bytes >= 1024 ? (file.bytes/1024).toFixed(1) + ' KB' : file.bytes + ' B'}</small>
    </button>)}{!files.length && <p className="muted">当前目录没有可浏览的文件</p>}</div></>
}

export function Preview({ scene, files, expanded, toggle, presentation, report, visible }: {
  scene:Scene; files:FileEntry[]; expanded:string; toggle:()=>void; presentation?:ProjectPresentation;
  report:(error:unknown)=>void; visible:boolean
}) {
  const [mode, setMode] = useState('graph')
  const [selected, setSelected] = useState('')
  const [document, setDocument] = useState<TextFile>()
  const [generation, setGeneration] = useState(0)
  const preview = useRef<HTMLDivElement>(null)
  const previewOperation = useRef(Promise.resolve())
  const address = presentation?.running ? presentation.webUrl : null
  const desktop = presentation?.running && presentation.runtimeKind==='desktop'
  const frame = useQuery({
    queryKey:['project-window-frame',scene.id,scene.root],
    queryFn:()=>call<string|null>('project_window_frame',projectScope(scene)),
    enabled:!!desktop&&visible, refetchInterval:1800, gcTime:0, retry:false,
  })
  const isCode = scene.template === 'code'
  const textFiles = files.filter(file => !file.directory)
  const current = textFiles.find(file => file.path === selected) ?? textFiles[0]
  useEffect(() => {
    setDocument(undefined)
    if (!current || scene.template === 'code') return
    let live = true
    call<TextFile>('read_file', { ...projectScope(scene), path:current.path })
      .then(value => { if (live) setDocument(value) }).catch(() => {})
    return () => { live = false }
  }, [scene.id, scene.root, scene.template, current?.path])

  const queuePreview = useCallback((command:string, args:Record<string,unknown>={})=>{
    previewOperation.current = previewOperation.current.then(
      ()=>call<void>(command,{sceneId:scene.id,...args}),
    ).catch(report)
  },[scene.id,report])

  useEffect(() => {
    if (!address || !isCode) return
    return () => queuePreview('close_preview')
  }, [address, scene.root, generation, isCode, queuePreview])

  useEffect(() => {
    const el = preview.current
    if (!address || !isCode || !el) return
    if (!visible) {
      queuePreview('hide_preview')
      return
    }
    const update = () => {
      const { x, y, width, height } = el.getBoundingClientRect()
      if (x >= 0 && y >= 0 && width >= 50 && height >= 40) {
        queuePreview('position_preview',{x,y,width,height,projectScope:{root:scene.root}})
      }
    }
    // Some layouts change the panel position while keeping the same size.
    update()
    const resize = new ResizeObserver(update)
    resize.observe(el)
    window.addEventListener('resize',update)
    return () => {
      window.removeEventListener('resize',update)
      resize.disconnect()
    }
  }, [address, scene.root, scene.layout, expanded, generation, isCode, visible, queuePreview])

  if (isCode) {
    const open = () => void call('open_preview',projectScope(scene)).catch(report)
    return <Panel id="preview" title="开发预览" icon={<Monitor />} expanded={expanded} toggle={toggle}
      actions={<>{address&&<button className="small-button" onClick={() => setGeneration(value=>value+1)}><RefreshCw />刷新网页</button>}
        {desktop&&<button className="small-button" onClick={open}><ArrowUpRight />打开程序窗口</button>}</>}>
      {address ? <>
        <div className="preview-address"><span>{address}</span></div>
        <div ref={preview} className="site-canvas"><button className="preview-fallback" onClick={open}>打开网页预览</button></div>
      </> : desktop && frame.data ? <div className="min-h-0 flex-1 overflow-hidden">
        <img className="size-full object-contain" src={frame.data} alt="项目正在运行的程序窗口" />
      </div> : <div className="empty panel-empty"><Monitor /><p>{desktop
        ? '可打开程序窗口查看运行界面'
        : presentation?.runtimeKind ? '开发环境当前未运行' : '项目运行后将在此显示开发预览'}</p></div>}
    </Panel>
  }
  const title = scene.template === 'docs' ? '资料总览' : '知识文档'
  return <Panel id="preview" title={title} expanded={expanded} toggle={toggle}
    actions={scene.template === 'docs' && <><button className="small-button" aria-pressed={mode==='graph'} onClick={()=>setMode('graph')}><Network />图谱</button>
      <button className="small-button" aria-pressed={mode==='cards'} onClick={()=>setMode('cards')}><LayoutGrid />资料卡片</button></>}>
    <div className={'document-canvas ' + (mode === 'cards' ? 'document-cards' : '')}>
      {!textFiles.length ? <div className="empty"><FileText /><p>选择目录后即可浏览场景资料</p></div> :
        <><div className="document-links">{scene.template==='docs' && mode==='graph' && <div className="graph-root"><Network />{scene.name}</div>}
          <div>{textFiles.slice(0,24).map(file => <button className="document-link" aria-pressed={current?.path===file.path} key={file.path} onClick={()=>setSelected(file.path)}><FileText />{file.name}</button>)}</div>
        </div>{current && <article className="document-body"><h3>{current.name}</h3>{document ? <Markdown>{document.body}</Markdown> : <p className="muted">此文件暂无可预览的文本</p>}</article>}</>}
    </div>
  </Panel>
}
