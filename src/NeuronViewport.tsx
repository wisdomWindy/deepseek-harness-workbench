import { useEffect, useRef, useState } from 'react'
import { Maximize, Minus, Plus } from 'lucide-react'
import {
  AmbientLight, Box3, CatmullRomCurve3, CanvasTexture, Color, DirectionalLight, EdgesGeometry, Group,
  IcosahedronGeometry, Line, LineBasicMaterial, LineSegments, BufferGeometry, Mesh, MeshBasicMaterial,
  MeshStandardMaterial, PerspectiveCamera, Raycaster, Scene, ShaderMaterial, Sphere, SphereGeometry, Sprite, SpriteMaterial,
  TorusGeometry, TubeGeometry, Vector2, Vector3, WebGLRenderer, AdditiveBlending, type Material,
} from 'three'
import { OrbitControls } from 'three/addons/controls/OrbitControls.js'
import { CSS2DObject, CSS2DRenderer } from 'three/addons/renderers/CSS2DRenderer.js'
import type { Neuron } from './CommandGraph'

type Viewport = {show:(nodes:Neuron[])=>void; highlight:(id:string)=>void; fit:()=>void; zoom:(scale:number)=>void; dispose:()=>void}
type Cell = {
  node:Neuron
  hit:Mesh<SphereGeometry,MeshBasicMaterial>
  core:Mesh<SphereGeometry,MeshStandardMaterial>
  shell:LineSegments<EdgesGeometry,LineBasicMaterial>
  orbit:Mesh<TorusGeometry,MeshBasicMaterial>
  outerOrbit:Mesh<TorusGeometry,MeshBasicMaterial>
  orbitAngle:number
  pulseDelay:number
  haloSize:number
  halo:Sprite
  label:HTMLButtonElement
}
type Fiber = {node:Neuron; line:Line<BufferGeometry,LineBasicMaterial>; pulse:Mesh<TubeGeometry,ShaderMaterial>}
const initialDirection=new Vector3(0.11,0.16,1).normalize()
const neuronColors:Record<Neuron['kind'],string>={root:'#8cdbff',scenes:'#69b3ff',project:'#4ce5bf',skills:'#b7a0ff',memories:'#ffcd93'}
const nodeRadius=(node:Neuron)=>node.kind==='root'?0.28:node.hub?0.19:0.135
const pulsePeriod=3.2

function createFiberPulse(curve:CatmullRomCurve3,color:string,departure:number,travelTime:number) {
  const geometry=new TubeGeometry(curve,32,0.022,5,false)
  const material=new ShaderMaterial({
    uniforms:{
      time:{value:0},
      period:{value:pulsePeriod},
      departure:{value:departure},
      travelTime:{value:travelTime},
      color:{value:new Color(color).lerp(new Color('white'),0.2)},
    },
    vertexShader:`
      varying float progress;
      void main() {
        progress = uv.x;
        gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
      }
    `,
    fragmentShader:`
      uniform float time;
      uniform float period;
      uniform float departure;
      uniform float travelTime;
      uniform vec3 color;
      varying float progress;
      void main() {
        float age = mod(time - departure - progress * travelTime, period);
        float light = smoothstep(0.0, 0.10, age) * (1.0 - smoothstep(0.10, 0.52, age));
        gl_FragColor = vec4(color, light * 0.9);
        #include <colorspace_fragment>
      }
    `,
    transparent:true,
    depthWrite:false,
    blending:AdditiveBlending,
  })
  return new Mesh(geometry,material)
}

function lightCell(cell:Cell,selection:string,time:number|undefined) {
  const active=cell.node.id===selection
  const muted=cell.label.dataset.muted==='true'
  const age=time===undefined?1:(time-cell.pulseDelay%pulsePeriod+pulsePeriod)%pulsePeriod
  const strength=age<0.16?Math.sin(age/0.16*Math.PI/2):Math.max(0,1-(age-0.16)/0.52)**2
  const brightness=muted?strength*0.16:strength
  cell.core.material.emissiveIntensity=(active?0.48:muted?0.08:0.22)+brightness*1.48
  cell.halo.material.opacity=(active?0.48:muted?0.07:0.23)+brightness*0.43
  const size=cell.haloSize*(1+brightness*0.32)
  cell.halo.scale.set(size,size,1)
}

function glowTexture() {
  const canvas=document.createElement('canvas')
  canvas.width=64
  canvas.height=64
  const context=canvas.getContext('2d')
  if(!context)throw new Error('无法创建节点光晕纹理')
  const gradient=context.createRadialGradient(32,32,0,32,32,32)
  gradient.addColorStop(0,'rgba(255,255,255,0.9)')
  gradient.addColorStop(0.24,'rgba(255,255,255,0.38)')
  gradient.addColorStop(0.55,'rgba(255,255,255,0.10)')
  gradient.addColorStop(1,'rgba(255,255,255,0)')
  context.fillStyle=gradient
  context.fillRect(0,0,64,64)
  return new CanvasTexture(canvas)
}

function createViewport(host:HTMLDivElement,select:(id:string)=>void,setUnavailable:(value:boolean)=>void):Viewport {
  const texture=glowTexture()
  const renderer=new WebGLRenderer({alpha:true,antialias:true})
  renderer.setPixelRatio(Math.min(window.devicePixelRatio||1,1.75))
  renderer.domElement.className='neuron-webgl'
  renderer.domElement.setAttribute('aria-label','三维神经元网络')
  renderer.domElement.setAttribute('role','img')
  const labels=new CSS2DRenderer()
  labels.domElement.className='neuron-labels'
  host.append(renderer.domElement,labels.domElement)
  const camera=new PerspectiveCamera(40,1,0.025,1000)
  camera.position.copy(initialDirection).multiplyScalar(12)
  const controls=new OrbitControls(camera,renderer.domElement)
  controls.enableDamping=true
  controls.dampingFactor=0.12
  controls.zoomSpeed=0.78
  const scene=new Scene()
  const graph=new Group()
  const light=new DirectionalLight('#dceeff',3.25)
  light.position.set(-3,5,7)
  scene.add(graph,light,new AmbientLight('#b3c9ff',1.05))
  const sphere=new SphereGeometry(1,28,20)
  const cage=new IcosahedronGeometry(1,0)
  const cageEdges=new EdgesGeometry(cage)
  cage.dispose()
  const orbitArc=new TorusGeometry(1.31,0.037,5,48,Math.PI*1.56)
  const outerArc=new TorusGeometry(1.52,0.022,5,48,Math.PI*1.26)
  const hitMaterial=new MeshBasicMaterial({visible:false})
  const white=new Color('white')
  const motion=window.matchMedia('(prefers-reduced-motion: reduce)')
  const ray=new Raycaster()
  const cells=new Map<string,Cell>()
  const fibers:Fiber[]=[]
  const materials:Material[]=[]
  const lines:BufferGeometry[]=[]
  const bounds=new Sphere()
  let dirty=true
  let lost=false
  let selected=''
  let needsFit=true
  let pulseStart=performance.now()
  let press:{id:number;x:number;y:number}|undefined
  const glow=(color:string,size:number,opacity:number)=>{
    const material=new SpriteMaterial({color,map:texture,opacity,transparent:true,depthWrite:false,blending:AdditiveBlending})
    materials.push(material)
    const sprite=new Sprite(material)
    sprite.scale.set(size,size,1)
    return sprite
  }
  const fit=()=>{
    if(!host.clientWidth||!host.clientHeight)return
    const vertical=camera.fov*Math.PI/360
    const halfAngle=Math.min(vertical,Math.atan(Math.tan(vertical)*camera.aspect))
    const radius=Math.max(bounds.radius,0.7)
    const distance=radius/Math.sin(halfAngle)*1.09
    controls.target.copy(bounds.center)
    controls.minDistance=radius*0.2
    controls.maxDistance=distance*3.4
    camera.position.copy(controls.target).addScaledVector(initialDirection,distance)
    camera.far=Math.max(120,controls.maxDistance+radius*2)
    camera.updateProjectionMatrix()
    controls.update()
    needsFit=false
    dirty=true
  }
  const resize=()=>{
    const {clientWidth:width,clientHeight:height}=host
    if(!width||!height)return
    renderer.setSize(width,height,false)
    labels.setSize(width,height)
    camera.aspect=width/height
    camera.updateProjectionMatrix()
    if(needsFit)fit()
    dirty=true
  }
  const observer=new ResizeObserver(resize)
  observer.observe(host)
  const markDirty=()=>{dirty=true}
  controls.addEventListener('change',markDirty)
  motion.addEventListener('change',markDirty)
  resize()

  const highlight=(id:string)=>{
    selected=id
    const neighbors=new Set([id])
    for(const {node,line} of fibers) {
      const related=node.id===id||node.parent===id
      if(related) {
        neighbors.add(node.id)
        if(node.parent)neighbors.add(node.parent)
      }
      line.material.opacity=!id?(node.parent==='root'?0.42:0.27):related?0.88:0.065
    }
    for(const cell of cells.values()) {
      const {node,core,shell,orbit,outerOrbit,label}=cell
      const active=node.id===id
      const muted=Boolean(id&&!neighbors.has(node.id))
      core.material.opacity=muted?0.24:1
      shell.material.opacity=active?1:muted?0.16:0.70
      orbit.material.opacity=active?0.96:muted?0.12:node.hub?0.82:0.67
      outerOrbit.visible=active||node.kind==='root'
      outerOrbit.material.opacity=muted?0.12:0.66
      label.dataset.muted=String(muted)
      label.setAttribute('aria-pressed',String(active))
      lightCell(cell,selected,undefined)
    }
    dirty=true
  }

  const clear=()=>{
    for(const cell of cells.values())cell.label.remove()
    graph.clear()
    for(const material of materials)material.dispose()
    for(const geometry of lines)geometry.dispose()
    cells.clear()
    fibers.length=0
    materials.length=0
    lines.length=0
  }

  const show=(nodes:Neuron[])=>{
    clear()
    pulseStart=performance.now()
    const box=new Box3()
    for(const [index,node] of nodes.entries()) {
      const color=neuronColors[node.kind]
      const radius=nodeRadius(node)
      const body=new Group()
      body.position.fromArray(node.position)
      body.scale.setScalar(radius)
      const core=new Mesh(sphere,new MeshStandardMaterial({
        color:new Color(color).lerp(white,0.18),emissive:color,roughness:0.34,metalness:0.12,transparent:true,
      }))
      core.scale.setScalar(0.72)
      const shell=new LineSegments(cageEdges,new LineBasicMaterial({color,transparent:true,depthWrite:false}))
      shell.rotation.set(0.28,0.37,index*0.4)
      const orbit=new Mesh(orbitArc,new MeshBasicMaterial({color,transparent:true,depthWrite:false}))
      const orbitAngle=index*2.4
      orbit.rotation.set(0.68+Math.sin(index)*0.22,0.56,orbitAngle)
      const outerOrbit=new Mesh(outerArc,new MeshBasicMaterial({color,transparent:true,depthWrite:false}))
      outerOrbit.rotation.set(-0.62,0.82,orbitAngle+0.9)
      const hit=new Mesh(sphere,hitMaterial)
      hit.position.copy(body.position)
      hit.scale.setScalar(radius*1.38)
      hit.userData.nodeId=node.id
      const haloSize=radius*6.4
      const halo=glow(color,haloSize,0.23)
      halo.position.copy(body.position)
      materials.push(core.material,shell.material,orbit.material,outerOrbit.material)
      const label=document.createElement('button')
      label.type='button'
      label.textContent=node.label
      label.title=node.label
      label.className='neuron-label'
      label.style.setProperty('--node-color',color)
      label.dataset.hub=String(Boolean(node.hub))
      label.dataset.kind=node.kind
      label.addEventListener('click',()=>select(node.id))
      const anchor=new CSS2DObject(label)
      anchor.position.copy(body.position)
      anchor.center.set(0.5,1)
      body.add(core,shell,orbit,outerOrbit)
      graph.add(body,hit,halo,anchor)
      cells.set(node.id,{node,hit,core,shell,orbit,outerOrbit,orbitAngle,pulseDelay:0,haloSize,halo,label})
      box.expandByPoint(body.position)
    }
    for(const cell of cells.values()) {
      const {node,hit}=cell
      const parent=node.parent&&cells.get(node.parent)
      if(!parent)continue
      const from=parent.hit.position
      const to=hit.position
      const offset=new Vector3().subVectors(to,from)
      const bend=new Vector3(-offset.y,offset.x,offset.y*0.65).normalize().multiplyScalar(Math.min(0.43,offset.length()*0.17))
      const curve=new CatmullRomCurve3([from,from.clone().lerp(to,0.38).add(bend),from.clone().lerp(to,0.72).addScaledVector(bend,0.75),to])
      const geometry=new BufferGeometry().setFromPoints(curve.getPoints(26))
      const color=neuronColors[node.kind]
      const material=new LineBasicMaterial({color,transparent:true,depthWrite:false})
      const line=new Line(geometry,material)
      lines.push(geometry)
      materials.push(material)
      graph.add(line)
      const departure=parent.pulseDelay+0.1
      const travelTime=Math.min(1.65,Math.max(0.72,curve.getLength()/2.25))
      cell.pulseDelay=departure+travelTime
      const pulse=createFiberPulse(curve,color,departure,travelTime)
      lines.push(pulse.geometry)
      materials.push(pulse.material)
      graph.add(pulse)
      fibers.push({node,line,pulse})
    }
    box.getBoundingSphere(bounds)
    highlight(selected)
    needsFit=true
    fit()
  }
  const zoom=(scale:number)=>{
    const offset=camera.position.clone().sub(controls.target)
    const distance=Math.min(controls.maxDistance,Math.max(controls.minDistance,offset.length()*scale))
    camera.position.copy(controls.target).add(offset.setLength(distance))
    controls.update()
  }
  const down=(event:PointerEvent)=>{
    if(event.isPrimary&&event.button===0)press={id:event.pointerId,x:event.clientX,y:event.clientY}
  }
  const move=(event:PointerEvent)=>{
    if(press?.id===event.pointerId&&Math.hypot(event.clientX-press.x,event.clientY-press.y)>5)press=undefined
  }
  const up=(event:PointerEvent)=>{
    const start=press
    press=undefined
    if(start?.id!==event.pointerId||Math.hypot(event.clientX-start.x,event.clientY-start.y)>5)return
    const rect=renderer.domElement.getBoundingClientRect()
    ray.setFromCamera(new Vector2(
      (event.clientX-rect.left)/rect.width*2-1,
      1-(event.clientY-rect.top)/rect.height*2,
    ),camera)
    const hit=ray.intersectObjects(Array.from(cells.values(),cell=>cell.hit),false)[0]
    select(hit?.object.userData.nodeId??'')
  }
  const cancel=()=>{press=undefined}
  const contextLost=(event:Event)=>{event.preventDefault();lost=true;setUnavailable(true)}
  const restored=()=>{lost=false;setUnavailable(false);dirty=true}
  const canvas=renderer.domElement
  canvas.addEventListener('pointerdown',down)
  canvas.addEventListener('pointermove',move)
  canvas.addEventListener('pointerup',up)
  canvas.addEventListener('pointercancel',cancel)
  canvas.addEventListener('webglcontextlost',contextLost)
  canvas.addEventListener('webglcontextrestored',restored)
  renderer.setAnimationLoop(time=>{
    if(lost||document.hidden)return
    controls.update()
    const animate=!motion.matches&&cells.size>0
    if(!dirty&&!animate)return
    const timeInCycle=Math.max(0,(time-pulseStart)/1000)%pulsePeriod
    for(const cell of cells.values())lightCell(cell,selected,animate?timeInCycle:undefined)
    if(animate) {
      for(const id of new Set(['root',selected])) {
        const cell=cells.get(id)
        if(!cell)continue
        const spin=time/7500
        cell.orbit.rotation.z=cell.orbitAngle+spin
        cell.outerOrbit.rotation.z=cell.orbitAngle+0.9-spin*0.7
      }
    }
    for(const {pulse,node} of fibers) {
      pulse.visible=animate&&(!selected||node.id===selected||node.parent===selected)
      pulse.material.uniforms.time.value=timeInCycle
    }
    renderer.render(scene,camera)
    labels.render(scene,camera)
    dirty=false
  })
  return {show,highlight,fit,zoom,dispose:()=>{
    renderer.setAnimationLoop(null)
    observer.disconnect()
    motion.removeEventListener('change',markDirty)
    controls.dispose()
    canvas.removeEventListener('pointerdown',down)
    canvas.removeEventListener('pointermove',move)
    canvas.removeEventListener('pointerup',up)
    canvas.removeEventListener('pointercancel',cancel)
    canvas.removeEventListener('webglcontextlost',contextLost)
    canvas.removeEventListener('webglcontextrestored',restored)
    clear()
    sphere.dispose()
    cageEdges.dispose()
    orbitArc.dispose()
    outerArc.dispose()
    hitMaterial.dispose()
    texture.dispose()
    renderer.dispose()
    renderer.forceContextLoss()
    canvas.remove()
    labels.domElement.remove()
  }}
}

export default function NeuronViewport({nodes,selected,select}:{nodes:Neuron[];selected:string;select:(id:string)=>void}) {
  const host=useRef<HTMLDivElement>(null)
  const viewport=useRef<Viewport>(null)
  const [unavailable,setUnavailable]=useState(false)
  useEffect(()=>{
    if(!host.current)return
    try {
      viewport.current=createViewport(host.current,select,setUnavailable)
    } catch {
      setUnavailable(true)
      return
    }
    return ()=>{viewport.current?.dispose();viewport.current=null}
  },[select])
  useEffect(()=>{viewport.current?.show(nodes)},[nodes])
  useEffect(()=>{viewport.current?.highlight(selected)},[selected])
  return <div className="command-graph-canvas relative min-h-0 flex-1 overflow-hidden">
    <div ref={host} className="absolute inset-0" />
    {unavailable?<div className="absolute inset-0 grid overflow-auto content-center gap-3 bg-[#0a101b] p-4">
      <p role="status" className="text-sm text-[var(--muted)]">当前图形环境无法显示三维图谱。</p>
      <div className="flex flex-wrap gap-2">{nodes.map(node=><button key={node.id} type="button"
        aria-pressed={selected===node.id} onClick={()=>select(node.id)}>{node.label}</button>)}</div>
    </div>:<div className="neuron-controls" role="group" aria-label="三维视角控制">
      <button type="button" title="放大" aria-label="放大" onClick={()=>viewport.current?.zoom(0.8)}><Plus /></button>
      <button type="button" title="缩小" aria-label="缩小" onClick={()=>viewport.current?.zoom(1.25)}><Minus /></button>
      <button type="button" title="重置视角" aria-label="重置视角" onClick={()=>viewport.current?.fit()}><Maximize /></button>
    </div>}
  </div>
}
