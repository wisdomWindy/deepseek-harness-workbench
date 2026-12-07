import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import * as Dialog from '@radix-ui/react-dialog'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { save } from '@tauri-apps/plugin-dialog'
import { ChevronLeft, ChevronRight, Download, FileText, Image as ImageIcon, LoaderCircle, Paperclip, RotateCw, X } from 'lucide-react'
import { call, formatError, type MessageAttachment } from './api'
import { Modal } from './components'

export type AttachmentScope = {sceneId:string; sessionId:string}
export type DraftAttachment = MessageAttachment & {state?:'uploading'|'error'; progress?:number; error?:string; source?:File}
const maxBytes = 2 * 1024 * 1024
const maxFiles = 8
const uploadLimits = '最多 8 个文件，合计 2 MB'
const control = 'size-6 rounded-full border-0 bg-[#303137] p-0 text-[#e4e4e8] shadow-md hover:bg-[#46474d]'

function readFile(file:File,onProgress:(progress:number)=>void) {
  return new Promise<string>((resolve,reject)=>{
    const reader = new FileReader()
    reader.onprogress = event=>{ if(event.lengthComputable) onProgress(event.loaded/event.total) }
    reader.onerror = ()=>reject(new Error('无法读取附件'))
    reader.onload = ()=>resolve(String(reader.result).split(',',2)[1])
    reader.readAsDataURL(file)
  })
}

export function useDraftAttachments(scope:AttachmentScope, enabled:boolean, report:(reason:unknown)=>void) {
  const client = useQueryClient()
  const queryKey = ['composer-attachments',scope.sessionId]
  const saved = useQuery({queryKey,enabled,queryFn:()=>call<MessageAttachment[]>('composer_attachments',scope)})
  const [local,setLocal] = useState<Record<string,DraftAttachment[]>>({})
  const queue = useRef(new Map<string,Promise<void>>())
  const current = local[scope.sessionId] ?? []
  const items:DraftAttachment[] = [...(saved.data??[]), ...current.filter(item=>!saved.data?.some(row=>row.id===item.id))]

  const edit = (update:(existing:DraftAttachment[])=>DraftAttachment[])=>setLocal(previous=>({
    ...previous,[scope.sessionId]:update(previous[scope.sessionId]??[]),
  }))
  const upload = (item:DraftAttachment)=>{
    const file = item.source
    if(!file) return
    const update = (change:Partial<DraftAttachment>)=>edit(rows=>rows.map(row=>row.id===item.id?{...row,...change}:row))
    update({state:'uploading',error:undefined,progress:undefined})
    const next = (queue.current.get(scope.sessionId)??Promise.resolve()).then(async()=>{
      try {
        if(!file.size||file.size>maxBytes) throw new Error('请添加 2 MB 以内的非空文件')
        const data = await readFile(file,progress=>update({progress}))
        const stored = await call<MessageAttachment>('add_composer_attachment',{...scope,upload:{id:item.id,name:item.name,data}})
        await client.cancelQueries({queryKey,exact:true})
        client.setQueryData<MessageAttachment[]>(queryKey,rows=>[...(rows??[]).filter(row=>row.id!==stored.id),stored])
        edit(rows=>rows.filter(row=>row.id!==item.id))
      } catch(reason) {
        update({state:'error',error:formatError(reason)})
      }
    })
    queue.current.set(scope.sessionId,next)
    void next.finally(()=>{ if(queue.current.get(scope.sessionId)===next) queue.current.delete(scope.sessionId) })
  }
  const add = (files:File[])=>{
    if(files.length===0) return
    if(saved.isPending||saved.isError) {report('附件列表尚未就绪，请稍后再试');return}
    if(items.length+files.length>maxFiles) {report(uploadLimits);return}
    const batch = files.map((file):DraftAttachment=>({
      id:crypto.randomUUID(),turnId:null,name:file.name||'剪贴板图片.png',mime:file.type,bytes:file.size,state:'uploading',source:file,
    }))
    edit(rows=>[...rows,...batch])
    batch.forEach(upload)
  }
  const remove = (item:DraftAttachment)=>{
    if(item.state==='uploading') return
    if(item.state==='error') {
      edit(rows=>rows.filter(row=>row.id!==item.id))
      return
    }
    void call('remove_composer_attachment',{...scope,id:item.id}).then(async()=>{
      await client.cancelQueries({queryKey,exact:true})
      client.setQueryData<MessageAttachment[]>(queryKey,rows=>rows?.filter(row=>row.id!==item.id))
    }).catch(report)
  }
  const accept = async (ids:string[])=>{
    await client.cancelQueries({queryKey,exact:true})
    client.setQueryData<MessageAttachment[]>(queryKey,rows=>rows?.filter(item=>!ids.includes(item.id)))
  }
  return {items,add,remove,retry:upload,accept,blocked:saved.isPending||saved.isError||items.some(item=>item.state)}
}

export function useAttachmentDrop(enabled:boolean, add:(files:File[])=>void, report:(reason:unknown)=>void) {
  const [active,setActive] = useState(false)
  const latest = useRef({add,report})
  useLayoutEffect(()=>{ latest.current = {add,report} },[add,report])
  useEffect(()=>{
    if(!enabled) {setActive(false);return}
    let depth=0
    const hasFiles = (event:DragEvent)=>event.dataTransfer?.types.includes('Files')
    const reset = ()=>{depth=0;setActive(false)}
    const enter = (event:DragEvent)=>{
      if(!hasFiles(event)) return
      event.preventDefault()
      depth+=1
      setActive(true)
    }
    const over = (event:DragEvent)=>{
      if(!hasFiles(event)) return
      event.preventDefault()
      if(event.dataTransfer) event.dataTransfer.dropEffect='copy'
    }
    const leave = (event:DragEvent)=>{
      if(!hasFiles(event)) return
      depth=Math.max(0,depth-1)
      if(depth===0) setActive(false)
    }
    const drop = (event:DragEvent)=>{
      if(!hasFiles(event)||!event.dataTransfer) return
      event.preventDefault()
      reset()
      const items = [...event.dataTransfer.items]
      const files = items.length ? items.flatMap(item=>{
        if(item.kind!=='file') return []
        if(item.webkitGetAsEntry?.()?.isDirectory) {
          latest.current.report('请拖入文件。可通过 @ 选择工作区材料。')
          return []
        }
        const file=item.getAsFile()
        return file?[file]:[]
      }) : [...event.dataTransfer.files]
      latest.current.add(files)
    }
    document.addEventListener('dragenter',enter)
    document.addEventListener('dragover',over)
    document.addEventListener('dragleave',leave)
    document.addEventListener('drop',drop)
    window.addEventListener('blur',reset)
    return ()=>{
      document.removeEventListener('dragenter',enter)
      document.removeEventListener('dragover',over)
      document.removeEventListener('dragleave',leave)
      document.removeEventListener('drop',drop)
      window.removeEventListener('blur',reset)
    }
  },[enabled])
  return active&&enabled
}

export function DropOverlay() {
  return createPortal(<div className="pointer-events-none fixed inset-0 z-40 grid place-items-center bg-black/65 p-5" aria-live="polite">
    <div className="grid size-full place-content-center justify-items-center gap-3 rounded-3xl border-2 border-dashed border-[#779fff]/70 bg-[#1a2437]/75">
      <Paperclip className="size-12 text-[#a3baff]" /><p className="text-xl font-medium">拖放文件到当前会话</p>
      <p className="text-sm text-[#b1bdce]">{uploadLimits}</p>
    </div>
  </div>,document.body)
}

type GalleryProps = {
  items:DraftAttachment[]
  scope:AttachmentScope
  remove?:(item:DraftAttachment)=>void
  retry?:(item:DraftAttachment)=>void
  report:(reason:unknown)=>void
}

function useAttachmentImage(item:DraftAttachment,scope:AttachmentScope) {
  return useQuery({
    queryKey:['conversation-image',scope.sessionId,item.id],enabled:item.mime.startsWith('image/')&&!item.state,
    queryFn:()=>call<string>('conversation_image',{...scope,id:item.id}),retry:false,staleTime:Infinity,
  })
}

function attachmentSize(bytes:number) {
  if(bytes<1024) return bytes+' B'
  if(bytes<1048576) return (bytes/1024).toFixed(1)+' KB'
  return (bytes/1048576).toFixed(1)+' MB'
}

export function QueueAttachment({item,scope}:{item:DraftAttachment;scope:AttachmentScope}) {
  const source=useAttachmentImage(item,scope)
  if(source.data) {
    return <img src={source.data} alt={item.name} title={item.name} className="size-[24px] shrink-0 rounded border-[0.5px] border-white/[0.06] bg-[#161618] object-cover" />
  }
  return <span className="inline-flex h-[24px] min-w-0 max-w-[180px] items-center gap-[4px] rounded border-[0.5px] border-white/[0.06] bg-[#161618] px-[6px]" title={item.name}>
    {item.mime.startsWith('image/')?<ImageIcon className="size-3.5 shrink-0" />:<FileText className="size-3.5 shrink-0" />}
    <span className="truncate text-[13px] text-[#ebeef2]">{item.name}</span>
    <small className="hidden shrink-0 text-[10px] text-[#9d9ea5] @min-[420px]:inline">{attachmentSize(item.bytes)}</small>
  </span>
}

export function AttachmentGallery({items,scope,remove,retry,report}:GalleryProps) {
  const list = useRef<HTMLDivElement>(null)
  const [edges,setEdges] = useState({left:false,right:false})
  const latestId = items.at(-1)?.id
  useLayoutEffect(()=>{
    const element = list.current
    if(!element||!remove) return
    const measure=()=>setEdges({left:element.scrollLeft>2,right:element.scrollWidth-element.scrollLeft-element.clientWidth>2})
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    element.addEventListener('scroll',measure,{passive:true})
    element.scrollLeft=element.scrollWidth
    measure()
    return ()=>{observer.disconnect();element.removeEventListener('scroll',measure)}
  },[latestId,items.length,Boolean(remove)])
  if(!items.length) return null
  const move = (direction:number)=>list.current?.scrollBy({left:direction*240,behavior:'smooth'})
  return <div className="relative min-w-0" aria-label={remove?'待发送附件':'消息附件'}>
    <div ref={list} className={remove?'flex gap-2.5 overflow-x-auto px-1 pb-0.5 [scrollbar-width:none]':'flex flex-wrap justify-end gap-2.5'}>
      {items.map(item=><AttachmentCard key={item.id} {...{item,scope,remove,retry,report}} large={!remove&&items.length===1} />)}
    </div>
    {remove&&edges.left&&<button type="button" className={control+' absolute top-5 left-1 z-1'} onClick={()=>move(-1)} aria-label="上一个附件"><ChevronLeft /></button>}
    {remove&&edges.right&&<button type="button" className={control+' absolute top-5 right-1 z-1'} onClick={()=>move(1)} aria-label="下一个附件"><ChevronRight /></button>}
  </div>
}

function AttachmentCard({item,scope,remove,retry,report,large}:Omit<GalleryProps,'items'> & {item:DraftAttachment; large:boolean}) {
  const image = item.mime.startsWith('image/')
  const document = item.mime.startsWith('application/vnd.openxmlformats-officedocument.')
  const [showText,setShowText]=useState(false)
  const preview=useQuery({
    queryKey:['conversation-document',scope.sessionId,item.id],
    enabled:showText,
    queryFn:()=>call<{text:string;truncated:boolean}>('conversation_document_preview',{...scope,id:item.id}),
  })
  const source = useAttachmentImage(item,scope)
  const download = ()=>{
    void save({defaultPath:item.name}).then(path=>path?call('save_conversation_attachment',{...scope,id:item.id,path}):undefined).catch(report)
  }
  const extension = item.name.split('.').length>1 ? item.name.split('.').at(-1)?.toUpperCase() : '文件'
  const size = attachmentSize(item.bytes)
  const readyFile = !remove&&!image&&item.mime!=='workspace'
  const body = <>
    <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-linear-to-br from-[#629df9] to-[#3d68d6] text-white">
      {item.state==='uploading'?<LoaderCircle className="size-4 motion-safe:animate-spin" />:item.state==='error'?<RotateCw className="size-4" />:<FileText className="size-4" />}
    </span>
    <span className="grid min-w-0 flex-1 text-left"><span className="truncate text-[13px] font-medium">{item.name}</span>
      <span className={'truncate text-[11px] '+(item.error?'text-[#efa6b0]':'text-[#afb1bb]')}>{item.error||(item.state==='uploading'?'正在添加…':extension+' · '+size)}</span></span>
    {readyFile&&<Download className="size-3.5 shrink-0 text-[#b9bfcb]" />}
  </>
  const fileStyle = 'flex h-16 w-full items-center gap-2.5 rounded-[16px] border border-[#45464b] bg-[#303035] px-3 text-[#edeef2]'
  return <div className={'group/attachment relative shrink-0 '+(image&&!item.state?(large?'max-w-[min(100%,240px)]':'w-16'):'w-[240px] max-w-full')}>
    {image&&!item.state ? source.data ?
      <Dialog.Root>
        <Dialog.Trigger asChild><button type="button" title={item.name} aria-label={'查看图片 '+item.name}
          className={'block cursor-zoom-in overflow-hidden rounded-[16px] border border-[#45464b] bg-[#303035] p-0 '+(large?'max-w-full':'size-16')}>
          <img className={large?'block max-h-60 max-w-full object-contain':'block size-full object-cover'} src={source.data} alt={item.name} />
        </button></Dialog.Trigger>
        <Dialog.Portal>
          <Dialog.Overlay className="fixed inset-0 z-51 bg-black/85" />
          <Dialog.Content className="pointer-events-none fixed inset-0 z-52 flex items-center justify-center p-8 outline-none" aria-describedby={undefined}>
            <Dialog.Title className="sr-only">{item.name}</Dialog.Title>
            <img className="pointer-events-auto max-h-[88vh] max-w-[88vw] rounded-lg object-contain" src={source.data} alt={item.name} />
            <Dialog.Close className={control+' pointer-events-auto absolute top-5 right-5'} aria-label="关闭图片"><X /></Dialog.Close>
          </Dialog.Content>
        </Dialog.Portal>
      </Dialog.Root> :
      <button type="button" onClick={()=>void source.refetch()} title={source.isError?'重试加载图片':'加载图片'} aria-label={source.isError?'重试加载图片 '+item.name:item.name}
        disabled={!source.isError} className={control+' !size-16 !rounded-[16px]'}>{source.isError?<RotateCw />:<ImageIcon />}</button>
      : document&&!item.state ?
        <button type="button" className={fileStyle+' hover:bg-[#3e4047]'} title={item.name}
          aria-label={'预览文档 '+item.name} onClick={()=>setShowText(true)}>{body}</button>
      : item.state==='error'||readyFile ?
        <button type="button" className={fileStyle+' hover:bg-[#3e4047]'} title={item.error??item.name}
          aria-label={(readyFile?'下载 ':'重试添加 ')+item.name} onClick={readyFile?download:()=>retry?.(item)}>{body}</button>
        : <div className={fileStyle} title={item.name}>{body}</div>}
    {showText&&<Modal title={item.name} wide close={()=>setShowText(false)}>
      <p className="text-xs">任务使用提取的文本，所有文档合计最多发送 64 KiB。</p>
      {preview.isPending&&<p role="status">正在读取文档</p>}
      {preview.isError&&<p role="alert">{formatError(preview.error)} <button type="button" onClick={()=>void preview.refetch()}>重试</button></p>}
      {preview.data&&<pre className="max-h-[55vh] overflow-auto whitespace-pre-wrap break-all">{preview.data.text}</pre>}
      {preview.data?.truncated&&<p>已达到文档预览上限。</p>}
      <div className="actions"><button type="button" onClick={download}>保存原文件</button></div>
    </Modal>}
    {item.state==='uploading'&&<span aria-hidden className="absolute right-3 bottom-1.5 left-3 h-0.5 overflow-hidden rounded-full bg-[#454954]">
      <span className="block h-full bg-[#82a6f7]" style={{width:Math.max(10,(item.progress??0)*100)+'%'}} /></span>}
    {remove&&item.state!=='uploading'&&<button type="button" aria-label={'移除 '+item.name} onClick={()=>remove(item)}
      className="absolute top-1 right-1 z-1 size-[18px] rounded-full border-0 bg-[#d4d6dc] p-0 text-[#22242b] hover:bg-white [@media(hover:hover)]:opacity-0 group-hover/attachment:opacity-100 focus:opacity-100"><X className="size-3" /></button>}
  </div>
}
