import { useQuery } from '@tanstack/react-query'
import { call, formatError, type Scene, type Turn } from './api'
import { Modal } from './components'

export type QuotedMessage = { role:'用户'|'助手'; text:string }

export function ConversationReference({source,close,quote}:{
  source:Scene; close:()=>void; quote:(message:QuotedMessage)=>void
}) {
  const history=useQuery({
    queryKey:['history',source.id,source.sessionId,'reference'],
    queryFn:()=>call<Turn[]>('history',{sceneId:source.id,archived:source.sessionId}),
  })
  const messages=(history.data??[]).flatMap(turn=>{
    if(turn.status!=='completed') return []
    const result:{id:string; message:QuotedMessage}[]=[]
    if(turn.prompt.trim()) result.push({id:turn.id+'-user',message:{role:'用户',text:turn.prompt}})
    if(turn.reply.trim()) result.push({id:turn.id+'-assistant',message:{role:'助手',text:turn.reply}})
    return result
  })
  return <Modal title={source.name+' · 会话引用'} close={close} wide>
    {history.isPending&&<p role="status" className="text-sm text-slate-400">正在读取会话</p>}
    {history.isError&&<div className="flex items-center justify-between gap-3">
      <p role="alert">{formatError(history.error)}</p>
      <button type="button" onClick={()=>void history.refetch()}>重试</button>
    </div>}
    {history.isSuccess&&messages.length===0&&<p className="text-sm text-slate-400">暂无已完成的消息</p>}
    {history.isSuccess&&messages.length>0&&
      <div className="grid max-h-[55vh] gap-3 overflow-y-auto p-1">
        {messages.map(({id,message})=><article key={id} className="grid gap-2 rounded-xl bg-[#232429] p-3">
          <strong className="text-sm">{message.role}</strong>
          <blockquote className="m-0 whitespace-pre-wrap break-words text-sm">{message.text}</blockquote>
          <button type="button" className="justify-self-end" onMouseDown={event=>{
            if(window.getSelection()?.toString()) event.preventDefault()
          }} onClick={event=>{
            const selection=window.getSelection()
            const body=event.currentTarget.previousElementSibling
            const selected=body?.contains(selection?.anchorNode??null)&&body?.contains(selection?.focusNode??null)
              ? selection?.toString().trim()
              : undefined
            quote({...message,text:selected||message.text})
          }}>引用</button>
        </article>)}
      </div>}
  </Modal>
}
