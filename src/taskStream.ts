import type { TaskEvent } from './api'
import type { ActiveTurn } from './Conversation'

export function applyTaskStream(turn:ActiveTurn, events:TaskEvent[]):ActiveTurn {
  let next=turn
  for (const event of events) {
    if (event.taskId!==turn.id || event.sequence!==(next.sequence??0)+1 || event.offset===undefined) continue
    if (event.kind==='delta' && event.offset<=next.reply.length) {
      const overlap=next.reply.length-event.offset
      next={...next,reply:next.reply+event.text.slice(overlap),sequence:event.sequence}
    } else if (event.kind==='tool' && event.offset<=next.activity.length) {
      const activity=event.offset===next.activity.length?[...next.activity,event.text]:next.activity
      next={...next,activity,sequence:event.sequence}
    }
  }
  return next
}
