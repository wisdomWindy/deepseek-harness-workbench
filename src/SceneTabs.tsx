import { useEffect, useRef, useState } from 'react'
import { closestCenter, DndContext, KeyboardSensor, PointerSensor, useSensor, useSensors, type DragEndEvent } from '@dnd-kit/core'
import { horizontalListSortingStrategy, SortableContext, sortableKeyboardCoordinates, useSortable } from '@dnd-kit/sortable'
import { FolderCode, FolderOpen, NotebookPen, Orbit } from 'lucide-react'
import { commandSceneId, templates, type ListedScene } from './api'

const templateIcons=[FolderCode,FolderOpen,NotebookPen]

export function SceneTabs({scenes,selected,counts,running,open,reorder}:{
  scenes:ListedScene[];selected:string;counts:Map<string,number>;running:(id:string)=>boolean
  open:(id:string)=>void;reorder:(id:string,targetId:string)=>Promise<void>
}) {
  const saving=useRef(false)
  const [busy,setBusy]=useState(false)
  const sensors=useSensors(
    useSensor(PointerSensor,{activationConstraint:{distance:6}}),
    useSensor(KeyboardSensor,{
      coordinateGetter:sortableKeyboardCoordinates,
      keyboardCodes:{start:['Space'],end:['Space','Enter'],cancel:['Escape']},
    }),
  )
  const active=scenes.filter(scene=>!scene.archived)
  const drop=async ({active,over}:DragEndEvent)=>{
    if(!over||active.id===over.id||saving.current)return
    saving.current=true
    setBusy(true)
    try { await reorder(String(active.id),String(over.id)) }
    finally { saving.current=false;setBusy(false) }
  }
  const sceneName=(id:string|number)=>scenes.find(scene=>scene.id===id)?.name??String(id)
  return <div className="scene-tabs flex min-w-0 items-center gap-[4px] overflow-x-auto p-[2px] [scrollbar-width:none]">
    <button type="button" aria-current={selected===commandSceneId} aria-label="命令台" onClick={()=>open(commandSceneId)}><Orbit /><span>命令台</span></button>
    <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={event=>void drop(event)}
      modifiers={ [({transform})=>({...transform,y:0})] }
      accessibility={{
        screenReaderInstructions:{draggable:'按空格开始排序，使用左右方向键移动，再按空格确认。按 Esc 取消。'},
        announcements:{
          onDragStart:({active})=>`正在移动 ${sceneName(active.id)}`,
          onDragOver:({active,over})=>over ? `${sceneName(active.id)} 移到 ${sceneName(over.id)} 的位置` : undefined,
          onDragEnd:({active,over})=>over ? `${sceneName(active.id)} 排序结束` : '未更改排序',
          onDragCancel:()=> '已取消排序',
        },
      }}>
      <SortableContext items={active.map(scene=>scene.id)} strategy={horizontalListSortingStrategy}>
        {scenes.filter(scene=>!scene.archived||scene.id===selected).map(scene=><SceneTab key={scene.id} scene={scene}
          selected={scene.id===selected} count={counts.get(scene.id)??0} running={running(scene.id)} busy={busy} open={open} />)}
      </SortableContext>
    </DndContext>
  </div>
}

function SceneTab({scene,selected,count,running,busy,open}:{
  scene:ListedScene;selected:boolean;count:number;running:boolean;busy:boolean;open:(id:string)=>void
}) {
  const {attributes,listeners,setNodeRef,node,transform,transition,isDragging}=useSortable({id:scene.id,disabled:busy||scene.archived})
  const Icon=templateIcons[templates.findIndex(template=>template.id===scene.template)]??FolderOpen
  useEffect(()=>{
    if(selected)node.current?.scrollIntoView({block:'nearest',inline:'nearest'})
  },[node,selected])
  return <button type="button" ref={setNodeRef} {...(!busy&&!scene.archived?{...attributes,...listeners}:{})}
    aria-current={selected} aria-label={scene.name} title={scene.name} onClick={()=>open(scene.id)}
    data-sortable={!scene.archived} data-dragging={isDragging}
    style={{transform:transform?`translate3d(${transform.x}px, 0, 0)`:undefined,transition}}>
    <Icon /><span className="truncate">{scene.name}</span>
    {count>0&&<b className="count shrink-0" title={count+' 项待确认'}>{count}</b>}
    {running&&<i className="dot blue" />}
  </button>
}
