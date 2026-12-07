import assert from 'node:assert/strict'
import test from 'node:test'
import { applyTaskStream } from './taskStream.ts'

test('reply and tool events catch up from one cursor without duplicating a restored snapshot', () => {
  const snapshot = {id:'task', prompt:'test', reply:'甲😀', activity:[]}
  const event = (sequence,kind,offset,text) => ({taskId:'task',sceneId:'scene',sequence,kind,offset,text})
  const first = event(1,'delta',0,'甲😀')
  const tool = event(2,'tool',0,'read_file · 完成')
  const last = event(3,'delta',3,'乙')
  assert.equal(applyTaskStream(snapshot,[last]),snapshot)
  const recovered = applyTaskStream(snapshot,[first,tool,last])
  assert.equal(recovered.sequence,3)
  assert.equal(recovered.reply,'甲😀乙')
  assert.deepEqual(recovered.activity,['read_file · 完成'])
  assert.equal(applyTaskStream(recovered,[first,tool,last]),recovered)
})
