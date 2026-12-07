import { lazy, Suspense, useMemo, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ArrowUpRight, Network, Search } from 'lucide-react'
import { call, commandSceneId, formatError, type ListedScene } from './api'
import { Panel } from './components'

type Item = {id:string;name:string;description?:string}
type Project = Item & {sceneId:string}
type Overview = {projects:Project[];memories:Item[];skills:Item[]}
export type Point3D = [number,number,number]
export type Neuron = {
  id:string
  label:string
  kind:'root'|'scenes'|'project'|'skills'|'memories'
  position:Point3D
  hub?:boolean
  parent?:string
  description?:string
  sceneId?:string
}

const NeuronViewport=lazy(()=>import('./NeuronViewport'))
const polar=(angle:number,radius:number,depth:number):Point3D=>[radius*Math.cos(angle),radius*Math.sin(angle),depth]

function buildNetwork(scenes:ListedScene[],overview:Overview|undefined,search:string) {
  const query=search.trim().toLocaleLowerCase()
  const matches=(item:Item)=>[item.name,item.description].some(value=>value?.toLocaleLowerCase().includes(query))
  const nodes:Neuron[]=[{id:'root',label:'命令台',kind:'root',position:[0,0,0],hub:true}]
  const groups=[
    {kind:'scenes',name:'工作场景',angle:2.76,depth:-0.82,items:scenes.filter(scene=>scene.id!==commandSceneId&&!scene.archived)},
    {kind:'skills',name:'技能索引',angle:0.4,depth:1.05,items:overview?.skills??[]},
    {kind:'memories',name:'共享记忆',angle:-1.56,depth:0.52,items:overview?.memories??[]},
  ] satisfies {kind:Neuron['kind'];name:string;angle:number;depth:number;items:Item[]}[]
  const projectsByScene=new Map<string,Project[]>()
  for(const project of overview?.projects??[]) {
    const owned=projectsByScene.get(project.sceneId)
    if(owned)owned.push(project)
    else projectsByScene.set(project.sceneId,[project])
  }

  for(const {kind,name,angle,depth,items} of groups) {
    const groupMatches=matches({id:kind,name})
    const branches=items.flatMap((item:Item)=>{
      const owned=kind==='scenes'?projectsByScene.get(item.id)??[]:[]
      const itemMatches=groupMatches||matches(item)
      const projects=itemMatches?owned:owned.filter(matches)
      return itemMatches||projects.length?[{item,projects}]:[]
    })
    if(!branches.length&&!groupMatches)continue
    nodes.push({id:kind,label:name,kind,position:polar(angle,1.75,depth),hub:true,parent:'root'})
    let offset=0
    let radius=3.35
    while(offset<branches.length) {
      const capacity=Math.floor(radius*1.8/1.15)
      const ring=branches.slice(offset,offset+capacity)
      ring.forEach(({item,projects},index)=>{
        const direction=angle+(index-(ring.length-1)/2)*Math.min(1.8/capacity,0.48)
        const z=depth+Math.cos((offset+index)*2.4)*1.3
        const id=kind+':'+item.id
        const sceneId=kind==='scenes'?item.id:undefined
        nodes.push({id,label:item.name,kind,position:polar(direction,radius,z),
          parent:kind,description:item.description,sceneId})
        projects.forEach((project,projectIndex)=>{
          const row=Math.floor(projectIndex/3)
          const columns=Math.min(3,projects.length-row*3)
          const projectRadius=radius+1.22+row*0.98
          const lateral=(projectIndex%3-(columns-1)/2)*0.88
          const position=polar(direction+lateral/projectRadius,projectRadius,z+Math.sin((projectIndex+1)*2.4)*0.95)
          nodes.push({id:'project:'+project.id,label:project.name,kind:'project',position,
            parent:id,description:'负责场景 · '+item.name,sceneId})
        })
      })
      offset+=ring.length
      radius+=1.35
    }
  }
  return nodes
}

export function CommandGraph({scenes,openScene,expanded,toggle}:{
  scenes:ListedScene[];openScene:(id:string)=>void;expanded:string;toggle:()=>void
}) {
  const [search,setSearch]=useState('')
  const [selected,setSelected]=useState('')
  const overview=useQuery({
    queryKey:['command-overview'],
    queryFn:()=>call<Overview>('command_overview'),
  })
  const nodes=useMemo(()=>buildNetwork(scenes,overview.data,search),[scenes,overview.data,search])
  const detail=nodes.find(node=>node.id===selected)
  const selectedScene=detail?.sceneId

  return <Panel id="command-graph" title="记忆神经元" icon={<Network />} expanded={expanded} toggle={toggle}>
    <div className="flex min-h-11 flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] px-3 py-2">
      <label className="flex items-center gap-2 text-[var(--muted)]"><Search aria-hidden="true" />
        <input aria-label="搜索关系图" placeholder="搜索场景、项目、技能和记忆" value={search}
          onChange={event=>{setSearch(event.target.value);setSelected('')}} className="w-60 px-2 py-1 text-sm" />
      </label>
      <span className="text-xs text-[var(--muted)]">拖动旋转 · 右键平移 · 滚轮缩放</span>
    </div>
    {overview.isError&&<div role="alert" className="flex items-center gap-2 px-3 py-2">
      {formatError(overview.error)}<button type="button" onClick={()=>void overview.refetch()}>重试</button>
    </div>}
    <Suspense fallback={<div role="status" className="command-graph-canvas grid min-h-0 flex-1 place-items-center">正在加载三维图谱</div>}>
      <NeuronViewport nodes={nodes} selected={detail?.id??''} select={setSelected} />
    </Suspense>
    {detail&&<div className="flex flex-wrap items-center gap-2 border-t border-[var(--border)] px-3 py-2">
      <strong>{detail.label}</strong>
      {detail.description&&<span className="text-sm text-[var(--muted)]">{detail.description}</span>}
      {selectedScene&&<button type="button" onClick={()=>openScene(selectedScene)}>打开负责场景 <ArrowUpRight /></button>}
    </div>}
    {search.trim()&&nodes.length===1&&<p role="status" className="px-3 py-2 text-sm text-[var(--muted)]">没有匹配的节点</p>}
  </Panel>
}
