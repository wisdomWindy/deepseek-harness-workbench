import { useId, useState } from 'react'
import { ArrowUp, Check, ChevronDown, ChevronUp, MessageCircle, SquarePen, Trash2, X } from 'lucide-react'
import { QueueAttachment, type AttachmentScope } from './Attachments'
import { type Turn } from './api'

const action = 'grid size-[28px] shrink-0 place-items-center rounded-full border-0 bg-transparent p-0 text-[var(--dsh-secondary)] hover:enabled:bg-[var(--dsh-hover)] focus-visible:outline-offset-[-2px] [&>svg]:size-[14px] [&>svg]:stroke-[1.15]'
const row = 'flex min-h-[36px] min-w-0 items-center gap-[10px] rounded-[12px] py-[4px] pr-[5px] pl-[12px]'

export function QueueDock({items,scope,running,change,resume,steer,report}:{
  items:Turn[];scope:AttachmentScope;running:boolean;
  change:(id:string,prompt:string|null)=>Promise<void>;resume:()=>Promise<void>;steer:(id:string)=>Promise<void>;report:(error:unknown)=>void
}) {
  const listId=useId()
  const [editing,setEditing]=useState<{id:string;prompt:string}>()
  const [busy,setBusy]=useState(false)
  const [expanded,setExpanded]=useState(false)
  const edit=editing&&items.some(turn=>turn.id===editing.id&&turn.status==='queued')?editing:undefined
  const steering=items.some(turn=>turn.status==='steering')
  const visible=items.length===1||expanded||!!edit

  const apply=async(operation:()=>Promise<void>,closeEdit=false)=>{
    setBusy(true)
    try {
      await operation()
      if(closeEdit) setEditing(undefined)
    } catch(error) {
      report(error)
    } finally {
      setBusy(false)
    }
  }

  if(!items.length) return null
  return <section aria-label="待发送消息" className="@container relative mx-[16px] -mb-[3px] overflow-hidden rounded-t-[16px] bg-[var(--dsh-queue)] py-[2px] before:pointer-events-none before:absolute before:inset-0 before:rounded-[inherit] before:border-[0.5px] before:border-b-0 before:border-[var(--dsh-queue-border)]">
    {items.length>1&&<div className="flex h-[36px] items-center">
      <button type="button" aria-controls={listId} aria-expanded={visible} disabled={!!edit||busy}
        onClick={()=>setExpanded(value=>!value)} className="h-full min-w-0 flex-1 justify-start gap-[10px] rounded-[12px] border-0 bg-transparent px-[12px] py-[4px] text-[13px] leading-[24px] font-medium hover:enabled:bg-[var(--dsh-hover)] focus-visible:outline-offset-[-2px]">
        <MessageCircle aria-hidden className="size-[14px] shrink-0 stroke-[1.15] text-[var(--dsh-secondary)]" />
        <span className="min-w-0 flex-1 truncate text-left">{items.length} 条排队消息</span>
        {visible?<ChevronDown className="size-[14px] text-[var(--dsh-secondary)]" />:<ChevronUp className="size-[14px] text-[var(--dsh-secondary)]" />}
      </button>
      {!visible&&!running&&<button type="button" className={action+' mr-[5px]'} title="继续发送" aria-label="继续发送"
        disabled={busy} onClick={()=>void apply(resume)}><ArrowUp className="size-3.5" /></button>}
    </div>}
    <ul id={listId} hidden={!visible} className="m-0 max-h-[180px] list-none overflow-y-auto p-0">
      {visible&&items.map((turn,index)=><li key={turn.id} className="not-first:shadow-[inset_0_1px_0_#ffffff0f]">
        {edit?.id===turn.id?<form onSubmit={event=>{
          event.preventDefault()
          if(busy||(!edit.prompt.trim()&&!turn.attachments?.length)) return
          void apply(()=>change(turn.id,edit.prompt),true)
        }} className={row}>
          {items.length===1&&<MessageCircle aria-hidden className="size-[14px] shrink-0 stroke-[1.15] text-[var(--dsh-secondary)]" />}
          <textarea aria-label="编辑待发送消息" autoFocus className="field-sizing-content min-h-[28px] min-w-0 flex-1 resize-none rounded-lg border border-[#555962] bg-[#161618] px-[8px] py-[3px] text-[13px] leading-[20px] text-[#ebeef2] focus:border-[#82aaff] focus-visible:outline-none"
            rows={1} maxLength={16000} value={edit.prompt} onChange={event=>setEditing({id:turn.id,prompt:event.target.value})}
            onKeyDown={event=>{
              if(event.nativeEvent.isComposing||event.nativeEvent.keyCode===229) return
              if(event.key==='Escape'&&!busy) {
                event.stopPropagation()
                setEditing(undefined)
              } else if(event.key==='Enter'&&!event.shiftKey) {
                event.preventDefault()
                event.currentTarget.form?.requestSubmit()
              }
            }} />
          <div className="flex shrink-0 items-center gap-[8px]">
            <button type="submit" className={action} title="保存" aria-label="保存"
              disabled={busy||(!edit.prompt.trim()&&!turn.attachments?.length)}><Check /></button>
            <button type="button" className={action} title="取消" aria-label="取消" disabled={busy}
              onClick={()=>setEditing(undefined)}><X /></button>
          </div>
        </form>:<div className={row}>
          {items.length===1&&<MessageCircle aria-hidden className="size-[14px] shrink-0 stroke-[1.15] text-[var(--dsh-secondary)]" />}
          {!!turn.attachments?.length&&<span className="flex max-w-[55%] min-w-0 items-center gap-1 overflow-hidden">
            {turn.attachments.map(item=><QueueAttachment key={item.id} {...{item,scope}} />)}
          </span>}
          <span className="min-w-0 flex-1 truncate text-[13px] leading-[20px] text-[#ebeef2]" title={turn.prompt}>{turn.prompt}</span>
          <div className="flex shrink-0 items-center gap-[8px]">
            <button type="button" className={action} title="编辑待发送消息" aria-label="编辑待发送消息"
              disabled={busy||turn.status==='steering'} onClick={()=>setEditing({id:turn.id,prompt:turn.prompt})}><SquarePen className="size-3.5" /></button>
            <button type="button" className={action} title="移除待发送消息" aria-label="移除待发送消息"
              disabled={busy||turn.status==='steering'} onClick={()=>void apply(()=>change(turn.id,null))}><Trash2 className="size-3.5" /></button>
            <button type="button" className={action} aria-label={running?'插话发送':'继续发送'}
              title={turn.status==='steering'?'正在插话发送…':running?'插话发送':index>0?'按队列顺序发送':'继续发送'}
              disabled={busy||steering||(!running&&index>0)} onClick={()=>void apply(running?()=>steer(turn.id):resume)}><ArrowUp className="size-3.5" /></button>
          </div>
        </div>}
        {turn.error&&<p role="status" className="px-3 pb-1.5 text-xs text-[#f5a9a9]">{turn.error}</p>}
      </li>)}
    </ul>
  </section>
}
