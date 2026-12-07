import { useCallback, useEffect, useRef, useState, type CSSProperties } from 'react'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate, useParams, useSearchParams } from 'react-router'
import { listen } from '@tauri-apps/api/event'
import { open, save } from '@tauri-apps/plugin-dialog'
import { isTauri } from '@tauri-apps/api/core'
import { ArrowUpRight, CircleAlert, FolderCode, FolderOpen, Globe, Layers3, Orbit, Settings2, ShieldCheck, X } from 'lucide-react'
import { beginTask, call, commandSceneId, defaultConversation, formatError, projectScope, sceneLayouts, workspaceFiles, type Connection, type ConversationSettings, type ConversationUsage, type FileEntry, type ListedScene, type Patch, type Permission, type ProjectPresentation, type Scene, type Skill, type TaskEvent, type TextFile, type Turn } from './api'
import { Files, IconButton, Modal, Panel, Preview } from './components'
import { composerMaxLength, Conversation, ConversationApproval, type ActiveTurn, type ComposerCommand, type ReferenceTrigger } from './Conversation'
import { ConversationReference, type QuotedMessage } from './ConversationReference'
import { AttachmentGallery, useDraftAttachments, type DraftAttachment } from './Attachments'
import { Centers, Diff, Settings } from './Centers'
import { Editor, type DocumentTab } from './Editor'
import { Collaboration } from './Collaboration'
import { Backup } from './Backup'
import { TemplateImport } from './TemplateImport'
import { TaskDetails } from './TaskDetails'
import { Projects } from './Projects'
import { applyTaskStream } from './taskStream'
import type { ArtifactPage, OutboundContext } from './api'
import { SceneManager } from './SceneManager'
import { SceneTabs } from './SceneTabs'
import { DshPlugins } from './DshPlugins'
import { CommandGraph } from './CommandGraph'
import { AppUpdate, useAppUpdate } from './AppUpdate'
import { Package } from 'lucide-react'

const views = [
  { id:'skills', label:'技能索引', Icon:Layers3 },
  { id:'plugins', label:'插件', Icon:Package },
  { id:'security', label:'安全与插件', Icon:ShieldCheck },
]

export function App() {
  const { sceneId, view } = useParams()
  const list = useQuery({ queryKey:['scenes'], queryFn:()=>call<ListedScene[]>('scenes') })
  const connection = useQuery({ queryKey:['connection'], queryFn:()=>call<Connection>('connection') })
  const scene = list.data?.find(item=>item.id===sceneId) ?? list.data?.find(item=>item.id===commandSceneId)
  if (!scene) return <div className="boot"><Orbit /><h1>场景工作台</h1><p>{list.error ? formatError(list.error) : '正在打开本地场景'}</p>
    {list.error && <button onClick={()=>void list.refetch()}>重试</button>}</div>
  return <Workbench scene={scene} scenes={list.data ?? []} view={views.some(item=>item.id===view)?view!:'session'} connection={connection.data} />
}

export const workbenchRoute = '/:sceneId?/:view?'

type TaskLimits = {modelCalls?:number;tokens?:number}
type TaskContract = {goal:string;deliverables:string;criteria:string}
type TaskPlan=TaskContract & {readFiles:string[];writeFiles:string[]}
type Inputs = { files:FileEntry[]; skills:string[]; connectors:string[]; limits:TaskLimits; contract:TaskContract;
  plan?:Pick<TaskPlan,'readFiles'|'writeFiles'>; outbound:{includeHistory:boolean;allowToolResults:boolean} }
const defaultInputs: Inputs = { files:[],skills:[],connectors:[],limits:{},contract:{goal:'',deliverables:'',criteria:''},
  outbound:{includeHistory:true,allowToolResults:true} }
type ConnectorAccess = { id:string; name:string; scenes:string[]; tools:string[] }
type McpApproval = { id:string; taskId:string; connector:string; endpoint:string; tool:string; arguments:unknown }

function DesktopApprovalDetails({approval}:{approval:McpApproval}) {
  const request=approval.arguments as {window?:unknown;operation?:unknown;element?:unknown;text?:unknown}|null
  const windowName=typeof request?.window==='string'?request.window:'由提供方匹配'
  const element=typeof request?.element==='string'?request.element:undefined
  const input=request?.operation==='type'&&typeof request.text==='string'?request.text:undefined
  return <dl className="grid grid-cols-[max-content_minmax(0,1fr)] gap-x-3 gap-y-1 text-sm">
    <dt className="muted">目标应用</dt><dd className="m-0 break-words">{approval.endpoint}</dd>
    <dt className="muted">操作</dt><dd className="m-0">{approval.tool}</dd>
    <dt className="muted">目标窗口</dt><dd className="m-0 break-words">{windowName}</dd>
    {element&&<><dt className="muted">控件</dt><dd className="m-0 break-words">{element}</dd></>}
    {input&&<>
      <dt className="muted">输入内容</dt><dd className="m-0 max-h-40 overflow-auto whitespace-pre-wrap break-words">{input}</dd>
    </>}
  </dl>
}
type ConfirmationItem = { id:string; taskId:string|null; kind:string; label:string; state:string; createdAt:string; turnStatus?:string|null }
const confirmationKind:Record<string,string>={patch:'文件变更',authorization:'补充授权',outbound:'外发范围',desktop:'Windows 桌面','skill-candidate':'技能候选'}
const confirmationState:Record<string,string>={pending:'待确认',approved:'已批准',rejected:'已拒绝',expired:'已过期',cancelled:'已取消'}

function Workbench({ scene, scenes, view, connection }: { scene:ListedScene; scenes:ListedScene[]; view:string; connection?:Connection }) {
  const client = useQueryClient()
  const commandScene=scene.id===commandSceneId
  const hasProjectManagement=scene.template==='code'
  const workScenes=scenes.filter(item=>item.id!==commandSceneId)
  const navigate = useNavigate()
  const [params,setParams]=useSearchParams()
  const [archiveSource,setArchiveSource]=useState<{sessionId:string;taskId:string}>()
  const [dialog, setDialog] = useState('')
  const [expandedPanel, setExpandedPanel] = useState<{sceneId:string;id:string}>()
  const expanded = view==='session'&&expandedPanel?.sceneId===scene.id ? expandedPanel.id : ''
  const [error, setError] = useState('')
  const [selectedTask, setSelectedTask] = useState<Turn>()
  const [reference,setReference] = useState<{source:Scene;targetSessionId:string;trigger:ReferenceTrigger}>()
  const [folders, setFolders] = useState<Record<string,string>>({})
  const [drafts, setDrafts] = useState<Record<string,string>>({})
  const [retryDrafts, setRetryDrafts] = useState<Record<string,string|undefined>>({})
  const [checkpointDrafts,setCheckpointDrafts]=useState<Record<string,string|undefined>>({})
  const [continuingSession,setContinuingSession]=useState<string>()
  const [draftingPlan,setDraftingPlan]=useState(false)
  const [proposedPlan,setProposedPlan]=useState<{sessionId:string;draft:string;plan:TaskPlan}>()
  const [dispatchDrafts, setDispatchDrafts] = useState<Record<string,string|undefined>>({})
  const [inputs, setInputs] = useState<Record<string,Inputs>>({})
  const [live, setLive] = useState<Record<string,ActiveTurn>>({})
  const [editor, setEditor] = useState<{projectKey:string;path:string}>()
  const [tabs, setTabs] = useState<Record<string,DocumentTab[]>>({})
  const [notice, setNotice] = useState<Record<string,string>>({})
  const [voiceState, setVoiceState] = useState('')
  const [voiceEnabled,setVoiceEnabled]=useState(()=>localStorage.getItem('dsh-plugin-voice')!=='off')
  const [voiceSeconds,setVoiceSeconds]=useState(0)
  const recorder = useRef<{ requestId:string; sceneId:string; sessionId:string; end:number; base:string; startedAt?:number; phase:'start'|'record'|'finish' }>(null)
  const composer = useRef<HTMLTextAreaElement>(null)
  const writes = useRef(new Map<string,Promise<unknown>>())
  const sending = useRef(new Set<string>())
  const resuming = useRef(new Set<string>())
  const projectKey = JSON.stringify([scene.id,scene.root])
  const inputKey = JSON.stringify([scene.sessionId,scene.root])
  const currentPath = folders[projectKey] || ''
  const currentInputs = inputs[inputKey] || defaultInputs
  const editorPath = editor?.projectKey===projectKey ? editor.path : ''
  const draft = drafts[scene.sessionId] ?? scene.draft
  const latestDraft=useRef(draft)
  latestDraft.current=draft
  const currentSession=useRef(scene.sessionId)
  currentSession.current=scene.sessionId
  useEffect(()=>{
    if(voiceState!=='录音中')return
    const tick=()=>{
      const startedAt=recorder.current?.startedAt
      if(startedAt!=null)setVoiceSeconds(Math.floor((performance.now()-startedAt)/1000))
    }
    tick()
    const timer=setInterval(tick,500)
    return ()=>clearInterval(timer)
  },[voiceState])
  const currentTabs = tabs[projectKey] || []
  const report = useCallback((reason:unknown)=>setError(formatError(reason)),[])
  const update = useAppUpdate(async()=>{
    if (Object.values(tabs).some(items=>items.some(item=>item.body!==item.original))) {
      throw new Error('请先保存文件编辑器中的修改')
    }
    if (editorPath) throw new Error('请保存并关闭文件编辑器后安装更新')
    await Promise.all(writes.current.values())
  })
  const [dismissedUpdate,setDismissedUpdate] = useState<string>()
  const availableUpdate = update.status.data?.available
  const close = () => {
    setDialog('')
    setReference(undefined)
  }
  const refresh = (key:string, id?:string)=>client.invalidateQueries({queryKey:id?[key,id]:[key]})
  const updateScene = (value:Scene, projectChanged=false) => client.setQueryData<ListedScene[]>(['scenes'], items=>{
    if (!items) return [{...value,archived:false}]
    return items.some(item=>item.id===value.id) ? items.map(item=>item.id===value.id?
      {...item,...value,root:projectChanged?value.root:item.root}:item) : [...items,{...value,archived:false}]
  })

  const files = useQuery({ ...workspaceFiles(scene,currentPath), enabled:!!scene.root })
  const turns = useQuery({
    queryKey:['history',scene.id,scene.sessionId],
    queryFn:()=>call<Turn[]>('history',{sceneId:scene.id}),
    refetchInterval:query=>live[scene.id]||query.state.data?.some(turn=>turn.status==='running') ? 1800 : false,
  })
  const visibleTask=selectedTask && (turns.data?.find(turn=>turn.id===selectedTask.id)??selectedTask)
  const sourceSession=params.get('sourceSession')
  const sourceTask=params.get('sourceTask')
  useEffect(()=>{
    if(view!=='session'||!sourceSession||!sourceTask) return
    if(sourceSession===scene.sessionId) {
      const source=turns.data?.find(turn=>turn.id===sourceTask)
      if(!source) return
      setSelectedTask(source)
      setDialog('task')
    } else {
      setArchiveSource({sessionId:sourceSession,taskId:sourceTask})
      setDialog('archive')
    }
    setParams(value=>{
      const next=new URLSearchParams(value)
      next.delete('sourceSession')
      next.delete('sourceTask')
      return next
    },{replace:true})
  },[sourceSession,sourceTask,scene.sessionId,turns.data,setParams,view])
  const latestOutput=useQuery({
    queryKey:['latest-project-artifact',scene.id,scene.root],enabled:view==='session'&&hasProjectManagement,
    queryFn:()=>call<ArtifactPage>('project_artifacts',{...projectScope(scene),before:null}),
  })
  const queued = (turns.data??[]).filter(turn=>turn.status==='queued'||turn.status==='steering')
  const persistedRun = turns.data?.find(turn=>turn.status==='running')
  useEffect(()=>{
    setLive(value=>{
      const current = value[scene.id]
      if (current && turns.data?.some(turn=>turn.id===current.id && !['running','queued'].includes(turn.status))) {
        const next={...value}
        delete next[scene.id]
        return next
      }
      if(!persistedRun || (current && current.id!==persistedRun.id)) return value
      const activity = JSON.parse(persistedRun.activity) as string[]
      if(!current) return {...value,[scene.id]:{...persistedRun,activity}}
      if(current.reply.length>=persistedRun.reply.length&&current.activity.length>=activity.length)return value
      return {...value,[scene.id]:{
        ...current,
        reply:current.reply.length>=persistedRun.reply.length?current.reply:persistedRun.reply,
        activity:current.activity.length>=activity.length?current.activity:activity,
      }}
    })
  },[persistedRun,scene.id,turns.data])
  const running = live[scene.id] ?? (persistedRun && {
    ...persistedRun, activity:JSON.parse(persistedRun.activity) as string[],
  })
  const enqueue = !!running||queued.length>0
  const runningId=running?.id
  const streamCursor=useRef(0)
  streamCursor.current=running?.sequence??0
  useEffect(()=>{
    if (!runningId) return
    const scope={sceneId:scene.id,sessionId:scene.sessionId,taskId:runningId}
    let disposed=false
    let fetching=false
    const catchUp=async()=>{
      if(fetching) return
      fetching=true
      try {
        let after=streamCursor.current
        while(!disposed) {
          const events=await call<TaskEvent[]>('replay_task_stream',{...scope,after})
          if(disposed || !events.length) break
          setLive(value=>{
            const turn=value[scope.sceneId]
            if(turn?.id!==runningId) return value
            const next=applyTaskStream(turn,events)
            return next===turn?value:{...value,[scope.sceneId]:next}
          })
          if(events.length<128) break
          after=events[events.length-1].sequence!
        }
      } catch {
        // Retry from the last applied event on the next poll.
      } finally {fetching=false}
    }
    void catchUp()
    const interval=window.setInterval(()=>void catchUp(),800)
    window.addEventListener('focus',catchUp)
    window.addEventListener('online',catchUp)
    return ()=>{
      disposed=true
      window.clearInterval(interval)
      window.removeEventListener('focus',catchUp)
      window.removeEventListener('online',catchUp)
    }
  },[scene.id,scene.sessionId,runningId])
  const sessionKey=['conversation',scene.sessionId]
  const sessionScope={sceneId:scene.id,sessionId:scene.sessionId}
  const draftAttachments=useDraftAttachments(sessionScope,view==='session',report)
  const referencedFiles:DraftAttachment[]=currentInputs.files.map(file=>({
    id:'workspace:'+file.path,turnId:null,name:file.path,mime:'workspace',bytes:file.bytes,
  }))
  const imageBlocked=draftAttachments.items.some(item=>item.mime.startsWith('image/'))
  const sessionSettings=useQuery({queryKey:sessionKey,queryFn:()=>call<ConversationSettings>('conversation_settings',sessionScope)})
  const preferences=sessionSettings.data||defaultConversation
  const latestTurn=turns.data?.at(-1)
  const continuation=useQuery({
    queryKey:['failed-continuation',scene.id,scene.sessionId,scene.root,preferences.model,latestTurn?.id,
      latestTurn?.status==='failed'?turns.dataUpdatedAt:0],
    enabled:view==='session'&&!scene.archived&&!enqueue&&latestTurn?.status==='failed',
    queryFn:()=>call<string|null>('continuable_failed_turn',sessionScope),
  })
  const taskInput = {
    id:'',...projectScope(scene),sessionId:scene.sessionId,prompt:draft,model:preferences.model,
    ...currentInputs,memory:true,files:currentInputs.files.map(file=>file.path),
    attachmentIds:draftAttachments.items.map(item=>item.id),consent:true,
    retryOf:retryDrafts[scene.sessionId],dispatchId:dispatchDrafts[scene.sessionId],
    checkpoint:!!retryDrafts[scene.sessionId]&&checkpointDrafts[scene.sessionId]===retryDrafts[scene.sessionId],
  }
  const outbound=useQuery({
    queryKey:['outbound-context',taskInput], enabled:dialog==='consent'&&sessionSettings.isSuccess,
    queryFn:()=>call<OutboundContext>('preview_task_context',{task:taskInput}), gcTime:0, retry:false,
  })
  const localModel=preferences.model.startsWith('ollama:')
  const incompatibleImage=imageBlocked&&preferences.model!=='deepseek-flash'
  const changePreferences=({agent_preset,...change}:Partial<ConversationSettings> & { acknowledge?:boolean })=>
    call<ConversationSettings>('set_conversation_settings',{...sessionScope,change:{
      ...change,agentPreset:agent_preset,
    }}).then(value=>{client.setQueryData(sessionKey,value);return value})
  const notify=(message:string)=>setNotice(value=>({...value,[scene.sessionId]:message}))
  const choosePermission=(permission:Permission)=>{
    if(permission===preferences.permission)return
    if(permission==='full-access')setDialog('full-access')
    else void changePreferences({permission}).catch(report)
  }
  const composerCommand=(command:ComposerCommand)=>{
    if(command==='goal'||command==='feedback'||command==='compact')setDialog(command)
    if(command==='plan')void changePreferences({plan:!preferences.plan}).then(value=>notify(value.plan?'已进入计划模式':'已退出计划模式')).catch(report)
    if(command==='export')void save({defaultPath:'conversation-'+scene.sessionId.slice(0,8)+'.zip',filters:[{name:'ZIP',extensions:['zip']}]})
      .then(path=>path?call('export_conversation',{...sessionScope,path}).then(()=>notify('会话日志已保存')):undefined).catch(report)
  }
  const pending = useQuery({ queryKey:['patches',scene.id], queryFn:()=>call<Patch[]>('patches',{ sceneId:scene.id }) })
  const mcpPending = useQuery({ queryKey:['mcp-pending',scene.id], queryFn:()=>call<McpApproval[]>('mcp_pending',{ sceneId:scene.id }) })
  const confirmationCounts=useQuery({
    queryKey:['confirmation-counts'],queryFn:()=>call<{sceneId:string;count:number}[]>('confirmation_counts'),
    refetchInterval:3000,
  })
  const confirmations=useQuery({
    queryKey:['confirmations',scene.id,scene.sessionId],queryFn:()=>call<ConfirmationItem[]>('action_confirmations',sessionScope),
    enabled:view==='session'&&!scene.archived,refetchInterval:query=>query.state.data?.length?2000:false,
  })
  const mcpAvailable = useQuery({ queryKey:['mcp'], enabled:dialog==='consent', queryFn:()=>call<ConnectorAccess[]>('mcp_connectors') })
  const skillIndex = useQuery({ queryKey:['skills',scene.id], enabled:dialog==='consent',
    queryFn:()=>call<Skill[]>('skills',{ sceneId:scene.id }) })

  useEffect(()=>{
    if (!isTauri()) return
    const listener = listen('workbench-exit-requested',()=>setDialog('exit'))
    return ()=>{ void listener.then(unlisten=>unlisten()).catch(()=>{}) }
  },[])
  useEffect(()=>{
    const listener = listen<string>('workbench-project-changed',({payload:id})=>{
      for (const key of ['scenes','projects','memory','patches','confirmation-counts','confirmations']) {
        void client.invalidateQueries({queryKey:key==='scenes'||key==='confirmation-counts'?[key]:[key,id]})
      }
      void client.invalidateQueries({queryKey:['command-overview']})
    })
    return ()=>{ void listener.then(unlisten=>unlisten()).catch(()=>{}) }
  },[client])
  useEffect(()=>{
    setDialog(open=>open==='consent'?'':open)
  },[projectKey])

  const changeDraft = (value:string, target=scene) => {
    const { id:sceneId,sessionId } = target
    setDrafts(current=>({...current,[sessionId]:value}))
    if(!value.trim()){
      setRetryDrafts(current=>({...current,[sessionId]:undefined}))
      setDispatchDrafts(current=>({...current,[sessionId]:undefined}))
    }
    const previous = writes.current.get(sessionId) ?? Promise.resolve()
    const operation = previous.catch(()=>{}).then(()=>call('save_draft',{sceneId,sessionId,draft:value}))
    writes.current.set(sessionId,operation)
    void operation.catch(report).finally(()=>{ if (writes.current.get(sessionId)===operation) writes.current.delete(sessionId) })
  }
  const quoteReference = (message:QuotedMessage) => {
    if(!reference) return
    const {source,targetSessionId,trigger}=reference
    if(targetSessionId!==scene.sessionId||trigger.draft!==draft) {
      close()
      report('草稿已变化，请重新选择引用位置。')
      return
    }
    const before=draft.slice(0,trigger.index)
    const after=draft.slice(trigger.index+1)
    const quotedLines=message.text.trim().split(/\r?\n/).map(line=>'> '+line).join('\n')
    const quote=[before&&'\n\n','> '+source.name.replace(/[\r\n]+/g,' ')+' · '+message.role,'\n>\n',quotedLines,'\n\n'].join('')
    const next=before+quote+after
    if(next.length>composerMaxLength||new TextEncoder().encode(next.trim()).byteLength>48*1024) {
      report('引用超过草稿长度上限，请选择较短的片段。')
      return
    }
    changeDraft(next)
    close()
    requestAnimationFrame(()=>{
      composer.current?.focus()
      composer.current?.setSelectionRange(before.length+quote.length,before.length+quote.length)
    })
  }
  const editInputs = (change:Partial<Inputs>) => setInputs(value=>({
    ...value,[inputKey]:{...(value[inputKey] || defaultInputs),...change},
  }))
  const addFileReference = (file:FileEntry) => {
    if(currentInputs.files.some(item=>item.path===file.path)) return true
    if(currentInputs.files.length>=12) {
      notify('每条消息最多引用 12 个工作区文件')
      return false
    }
    editInputs({files:[...currentInputs.files,file]})
    return true
  }
  const toggleExpanded = (id:string)=>setExpandedPanel(expanded===id?undefined:{sceneId:scene.id,id})
  const changeProject = (value:Scene) => {
    updateScene(value,true)
    void refresh('scenes')
  }
  const chooseRoot = async () => {
    try {
      const root = await open({ directory:true,multiple:false,title:'选择此场景的项目目录' })
      if (typeof root !== 'string') return
      changeProject(await call<Scene>('set_root',{...projectScope(scene),root}))
    } catch (reason) { report(reason) }
  }
  const openProject = async (id:string) => {
    changeProject(await call<Scene>('select_project',{sceneId:scene.id,id,operation:'open'}))
  }

  const cancelVoice = () => {
    const capture = recorder.current
    setVoiceState('')
    if (!capture) return
    recorder.current = null
    if (capture.phase==='record') void call('stop_voice',{ sessionId:capture.sessionId,requestId:capture.requestId,cancel:true }).catch(()=>{})
  }
  const toggleVoice = () => {
    if (voiceEnabled) cancelVoice()
    localStorage.setItem('dsh-plugin-voice',voiceEnabled?'off':'on')
    setVoiceEnabled(!voiceEnabled)
  }
  const chooseScene = (id:string, next='session') => {
    cancelVoice()
    close()
    setEditor(undefined)
    setExpandedPanel(undefined)
    navigate('/' + id + '/' + next)
  }
  const voice = async () => {
    const current = recorder.current
    if (current?.phase==='record') {
      current.phase='finish'
      setVoiceState('转写中')
      try {
        const text = await call<string>('stop_voice',{sessionId:current.sessionId,requestId:current.requestId,cancel:false})
        if (recorder.current!==current||currentSession.current!==current.sessionId) return
        const original=latestDraft.current
        const position = original===current.base ? current.end : original.length
        // Keep an existing selection intact and insert just after it.
        const value = original.slice(0,position) + text + original.slice(position)
        if(value.length>composerMaxLength||new TextEncoder().encode(value.trim()).byteLength>48*1024) {
          setVoiceState('转写内容超出草稿上限，请缩短后重录')
          return
        }
        changeDraft(value)
        setVoiceState('转写已填入草稿')
        requestAnimationFrame(()=>{
          if(currentSession.current!==current.sessionId)return
          composer.current?.focus()
          composer.current?.setSelectionRange(position+text.length,position+text.length)
        })
      } catch (reason) { if (recorder.current===current) setVoiceState(formatError(reason)) }
      finally { if (recorder.current===current) recorder.current = null }
      return
    }
    if (current) return
    const capture: NonNullable<typeof recorder.current> = {
      requestId:crypto.randomUUID(),sceneId:scene.id,sessionId:scene.sessionId,
      end:composer.current?.selectionEnd??draft.length,base:draft,phase:'start',
    }
    recorder.current=capture
    setVoiceSeconds(0)
    setVoiceState('正在启动录音')
    try {
      await call('start_voice',{sceneId:scene.id,sessionId:scene.sessionId,requestId:capture.requestId})
      if (recorder.current!==capture) {
        await call('stop_voice',{sessionId:capture.sessionId,requestId:capture.requestId,cancel:true})
        return
      }
      capture.phase='record'
      capture.startedAt=performance.now()
      setVoiceState('录音中')
    } catch (reason) {
      if (recorder.current===capture) { recorder.current=null;setVoiceState(formatError(reason)) }
    }
  }

  const onEvent = (event:TaskEvent) => {
    if(event.kind==='desktop-access') {
      void refresh('desktop-access',event.sceneId)
      void refresh('mcp-pending',event.sceneId)
      void refresh('confirmations',event.sceneId)
      void refresh('confirmation-counts')
      return
    }
    if(['pending','mcp-approval','completed','cancelled','failed','interrupted'].includes(event.kind)) {
      void refresh('confirmations',event.sceneId)
      void refresh('confirmation-counts')
    }
    if(event.kind==='session-archived') {
      setNotice(value=>Object.fromEntries(Object.entries(value).filter(([id])=>id!==event.taskId)))
      setLive(value=>{
        const next={...value}
        delete next[event.sceneId]
        return next
      })
      void refresh('archive',event.sceneId)
      void client.fetchQuery({queryKey:['scenes'],queryFn:()=>call<ListedScene[]>('scenes'),staleTime:0}).then(items=>{
        const next=items.find(item=>item.id===event.sceneId)
        if(next) setNotice(value=>({...value,[next.sessionId]:'已归档原会话，交接已带入新会话'}))
      }).catch(report)
      return
    }
    if(event.kind==='archive-blocked') {
      report(event.text)
      return
    }
    if(event.kind==='rotation-draft') {
      void refresh('rotation-draft',event.sceneId)
      setNotice(value=>({...value,[event.taskId]:'交接草稿已保存，可在会话归档中编辑并确认'}))
      return
    }
    if(event.kind==='project-presentation') {
      void refresh('project-presentation',event.sceneId)
      void refresh('project-window-frame',event.sceneId)
      return
    }
    if(event.kind==='skills-changed') {
      void refresh('skills')
      return
    }
    if(event.kind==='global-rules') {
      void refresh('outbound-context')
      return
    }
    if(event.kind==='scene-context') {
      void refresh('scenes')
      return
    }
    if(event.kind==='scene-dispatch') {
      void refresh('dispatches')
      return
    }
    if(event.kind==='artifact'||event.kind==='completed') {
      void refresh('project-artifacts',event.sceneId)
      void refresh('latest-project-artifact',event.sceneId)
    }
    if(event.kind==='queue-started') {
      const target = scenes.find(item=>item.id===event.sceneId)
      const items = client.getQueryData<Turn[]>(['history',event.sceneId,target?.sessionId])
      const attachments = items?.find(item=>item.id===event.taskId)?.attachments
      setLive(value=>value[event.sceneId]?.id===event.taskId?value:({...value,[event.sceneId]:{
        id:event.taskId,prompt:event.text,reply:'',activity:[],attachments,
      }}))
      void refresh('history',event.sceneId)
      return
    }
    if(event.kind==='queue-blocked'||event.kind==='queue-idle'||event.kind==='queue-steered') {
      void refresh('history',event.sceneId)
      return
    }
    if (event.kind==='pending') void refresh('patches',event.sceneId)
    if (event.kind==='mcp-approval'||['completed','cancelled','failed','interrupted'].includes(event.kind)) void refresh('mcp-pending',event.sceneId)
    if (event.kind==='layout') void refresh('scenes')
    if (event.kind==='usage') {
      const target=scenes.find(item=>item.id===event.sceneId)
      if(target) {
        const usage=JSON.parse(event.text) as ConversationUsage
        client.setQueryData<ConversationSettings>(['conversation',target.sessionId],value=>value&&({...value,usage}))
      }
      return
    }
    if (['completed','cancelled','failed','interrupted'].includes(event.kind)) {
      void Promise.all([refresh('history',event.sceneId),refresh('patches',event.sceneId),refresh('task-execution',event.sceneId)]).finally(()=>{
        setLive(value=>{ const next={...value}; if (next[event.sceneId]?.id===event.taskId) delete next[event.sceneId]; return next })
        if ((event.kind==='failed'||event.kind==='interrupted') && event.text) report(event.text)
      })
      return
    }
    if(event.kind==='tool'||event.kind==='tool-running') {
      void refresh('task-execution',event.sceneId)
      void refresh('history',event.sceneId)
    }
    setLive(value=>{
      const turn=value[event.sceneId]
      if (!turn || turn.id!==event.taskId) return value
      const next=applyTaskStream(turn,[event])
      return next===turn?value:{...value,[event.sceneId]:next}
    })
  }
  const queueEvents = useRef(onEvent)
  useEffect(()=>{queueEvents.current=onEvent})
  useEffect(()=>{
    if(!isTauri()) return
    const subscription = listen<TaskEvent>('conversation-queue-event',event=>queueEvents.current(event.payload))
    return ()=>{void subscription.then(unlisten=>unlisten()).catch(()=>{})}
  },[])
  const changeQueued = async (taskId:string,prompt:string|null) => {
    await call('change_queued_task',{...sessionScope,taskId,prompt})
    await refresh('history',scene.id)
  }
  const steerQueue = async (taskId?:string) => {
    if(!running || resuming.current.has(scene.sessionId)) return
    resuming.current.add(scene.sessionId)
    try {
      await call('steer_task_queue',{...sessionScope,runningId:running.id,taskId:taskId??null})
    } finally {
      await refresh('history',scene.id)
      resuming.current.delete(scene.sessionId)
    }
  }
  const resumeQueue = async () => {
    if(resuming.current.has(scene.sessionId)) return
    if(!localModel&&!connection?.hasKey) {
      setDialog('settings')
      return
    }
    resuming.current.add(scene.sessionId)
    try {
      await call('resume_task_queue',sessionScope)
    } finally {
      resuming.current.delete(scene.sessionId)
      await refresh('history',scene.id)
    }
  }
  const continueFailed = async (taskId:string) => {
    if (enqueue || latestDraft.current.trim() || draftAttachments.items.length || draftAttachments.blocked
        || referencedFiles.length || sending.current.has(scene.sessionId)) return
    if (!localModel&&!connection?.hasKey) {
      setDialog('settings')
      return
    }
    sending.current.add(scene.sessionId)
    setContinuingSession(scene.sessionId)
    setError('')
    try {
      await writes.current.get(scene.sessionId)
      if (currentSession.current!==scene.sessionId || latestDraft.current.trim()) return
      await beginTask({...taskInput,id:crypto.randomUUID()},'',onEvent,false,taskId)
      await refresh('history',scene.id)
    } catch (reason) {
      report(reason)
      await continuation.refetch()
    } finally {
      sending.current.delete(scene.sessionId)
      setContinuingSession(current=>current===scene.sessionId?undefined:current)
    }
  }
  const send = async () => {
    const uploaded=draftAttachments.items
    const fingerprint=outbound.data?.fingerprint
    if (!fingerprint || outbound.isFetching || outbound.isError || sending.current.has(scene.sessionId) || draftAttachments.blocked || incompatibleImage || (!draft.trim()&&!uploaded.length&&!referencedFiles.length)) return
    sending.current.add(scene.sessionId)
    const attachmentIds=uploaded.map(item=>item.id)
    const id = crypto.randomUUID()
    setError('')
    try {
      await writes.current.get(scene.sessionId)
      if(!enqueue) {
        setLive(value=>({...value,[scene.id]:{id,prompt:draft.trim(),reply:'',activity:[],attachments:[...uploaded,...referencedFiles]}}))
      }
      await beginTask({...taskInput,id},fingerprint,onEvent,enqueue)
      if(currentSession.current===scene.sessionId) close()
      void refresh('confirmation-counts')
      void refresh('confirmations',scene.id)
      await draftAttachments.accept(attachmentIds)
      if(enqueue) await refresh('history',scene.id)
      setDrafts(value=>value[scene.sessionId]===undefined||value[scene.sessionId]===draft?{...value,[scene.sessionId]:''}:value)
      setRetryDrafts(value=>({...value,[scene.sessionId]:undefined}))
      setCheckpointDrafts(value=>({...value,[scene.sessionId]:undefined}))
      setDispatchDrafts(value=>({...value,[scene.sessionId]:undefined}))
      setInputs(value=>({
        ...value,
        [inputKey]:{
          ...defaultInputs,
          files:(value[inputKey]?.files??[]).filter(file=>!currentInputs.files.some(sent=>sent.path===file.path)),
        },
      }))
    } catch (reason) {
      setLive(value=>{ const next={...value}; if (next[scene.id]?.id===id) delete next[scene.id]; return next })
      if(formatError(reason).startsWith('发送上下文已变化')) void outbound.refetch()
      report(reason)
    } finally {
      sending.current.delete(scene.sessionId)
    }
  }
  const openFile = async (path:string) => {
    try {
      if (!currentTabs.some(file=>file.path===path)) {
        const file=await call<TextFile>('read_file',{...projectScope(scene),path})
        setTabs(value=>{
          const files=value[projectKey]||[]
          if(files.some(item=>item.path===file.path))return value
          return {...value,[projectKey]:[...files,{...file,original:file.body}]}
        })
      }
      setEditor({projectKey,path})
    } catch (reason) { report(reason) }
  }
  const closeTab = (path:string)=>{
    const file=currentTabs.find(file=>file.path===path)
    if (file && file.body!==file.original && !window.confirm('关闭此标签并丢弃未保存的修改？')) return
    const remaining=currentTabs.filter(file=>file.path!==path)
    setTabs(value=>({...value,[projectKey]:remaining}))
    if (editorPath===path) {
      const next=remaining.at(-1)
      setEditor(next?{projectKey,path:next.path}:undefined)
    }
  }
  const approval = async (patch:Patch, approve:boolean) => {
    try {
      await call('decide_patch',{sceneId:scene.id,patchId:patch.id,approve})
      notify(approve?'已应用并核对文件':'已拒绝文件变更')
    } catch (reason) {
      report(reason)
    } finally {
      await Promise.all([refresh('patches',scene.id),refresh('files',scene.id),
        refresh('confirmations',scene.id),refresh('confirmation-counts')])
    }
  }
  const decideMcp=async (item:McpApproval,approved:boolean)=>{
    try {
      await call('decide_mcp',{sceneId:scene.id,taskId:item.taskId,id:item.id,approved})
    } catch(error) {
      report(error)
    } finally {
      await Promise.all([mcpPending.refetch(),confirmations.refetch(),refresh('confirmation-counts')])
    }
  }
  const grid = sceneGridStyle(scene.layout)
  const changeLayout = async (layout:string) => {
    const updated = await call<Scene>('apply_layout',{sceneId:scene.id,sessionId:scene.sessionId,revision:scene.layoutRev,layout})
    updateScene(updated)
    return updated
  }
  const presentation = useQuery({
    queryKey:['project-presentation',scene.id,scene.root],
    queryFn:()=>call<ProjectPresentation>('project_presentation',projectScope(scene)),
    enabled:view==='session'&&scene.template==='code'&&!!scene.root&&!scene.archived,
    refetchInterval:query=>query.state.data?.runtimeKind?3000:false,
  })
  const releaseUrl = scene.root && !scene.archived ? presentation.data?.releaseUrl : undefined
  const fileList = files.data || []
  const patchList = pending.data || []
  const connectorList = (mcpAvailable.data || []).filter(item=>item.scenes.includes(scene.id) && item.tools.length>0)
  const mcpList = mcpPending.data || []
  const counts=new Map(confirmationCounts.data?.map(item=>[item.sceneId,item.count]))
  const openTask=(turn:Turn)=>{setSelectedTask(turn);setDialog('task')}
  const confirmationItems = confirmations.data ?? []
  const activeApproval = confirmationItems.find(item=>item.kind!=='patch')
    ?? confirmationItems.find(item=>item.turnStatus==='completed'&&patchList.some(patch=>patch.id===item.id&&patch.root===scene.root))
    ?? confirmationItems[0]
  const approvalPatch = patchList.find(patch=>activeApproval?.kind==='patch'&&patch.id===activeApproval.id)
  const approvalMcp = mcpList.find(item=>activeApproval?.kind!=='patch'&&item.id===activeApproval?.id&&item.taskId===activeApproval.taskId)
  const patchReady = !!approvalPatch&&activeApproval?.turnStatus==='completed'&&approvalPatch.root===scene.root
  const approvalPanel = activeApproval&&<ConversationApproval key={activeApproval.kind+':'+activeApproval.id}
    title={activeApproval.label} remaining={confirmationItems.length-1}
    decision={approvalMcp?approved=>decideMcp(approvalMcp,approved):patchReady?approved=>approval(approvalPatch,approved):undefined}
    allowLabel={approvalPatch?'批准应用':approvalMcp?.tool==='批准系统输入'?'批准系统输入':'允许本次'}>
    {approvalMcp ? <>
      {activeApproval.kind==='desktop' ? <DesktopApprovalDetails approval={approvalMcp} /> : <>
        <p className="path-text">{approvalMcp.endpoint}</p>
        <details open><summary>{approvalMcp.connector==='模型外发'?'将发送给模型的工具结果':'工具参数'}</summary>
          <pre className="whitespace-pre-wrap break-words">{JSON.stringify(approvalMcp.arguments,null,2)}</pre>
        </details>
      </>}
      <p>{activeApproval.kind==='desktop'
        ? '批准仅用于本次桌面操作。读取结果会返回本次 Agent 任务。'
        : approvalMcp.connector==='模型外发'?'批准后会把上述结果发送给本次任务的模型。':'批准后将发送上述参数，工具结果会返回本次 Agent 任务。'}</p>
    </> : approvalPatch ? <>
      <p className="path-text">{approvalPatch.root}</p>
      <Diff before={approvalPatch.before} after={approvalPatch.body} />
      {!patchReady&&<p>{approvalPatch.root!==scene.root?'切换到变更所属的项目后可以处理。':'任务完成后可以处理此文件变更。'}</p>}
    </> : <p role="status">正在读取确认详情… <button type="button" onClick={()=>void Promise.all([mcpPending.refetch(),pending.refetch(),confirmations.refetch()])}>重试</button></p>}
  </ConversationApproval>
  const skills = skillIndex.data?.filter(skill=>skill.enabled!==false&&!skill.autoUse) || []
  return <div className="app" onKeyDown={event=>{
    if(event.key==='Escape'&&!event.defaultPrevented&&expanded&&!dialog&&!editorPath)setExpandedPanel(undefined)
  }}>
    <header className="app-title" inert={!!expanded}>
      <span className="brand shrink-0 whitespace-nowrap"><span className="logo"><Orbit /></span><strong>场景工作台</strong></span>
      <nav aria-label="场景" className="flex min-w-0 flex-1 items-center gap-[4px] border-l border-[var(--border)] pl-[8px]">
        <SceneTabs scenes={workScenes} selected={scene.id} counts={counts} running={id=>!!live[id]} open={chooseScene}
          reorder={async (sceneId,targetId)=>{
            try {
              await call('reorder_scene',{sceneId,targetId})
              await refresh('scenes')
            } catch (reason) { report(reason) }
          }} />
      </nav>
      <nav aria-label="工作台功能" className="workbench-nav">{views.map(({id,label,Icon})=>
        <Link to={'/' + scene.id + '/' + id} key={id} title={label} aria-label={label} aria-current={view===id?'page':undefined}
          onClick={()=>{cancelVoice();setExpandedPanel(undefined)}}><Icon /></Link>)}
        <IconButton name="设置" onClick={()=>setDialog('settings')}><Settings2 /></IconButton>
      </nav></header>
    {connection?.recovery&&<aside role="alert" inert={!!expanded} className="flex flex-wrap items-center gap-2 border-b border-[var(--border)] px-4 py-2">
      <strong>恢复模式</strong><span>当前使用独立恢复数据目录。</span>
      <details><summary>查看启动错误</summary><p>{connection.recovery}</p></details>
      <button type="button" onClick={()=>setDialog('backup')}>从备份恢复</button>
    </aside>}
    {view==='session' ? <main className="scene-grid" data-template={commandScene?undefined:scene.template} data-layout={commandScene?'command':grid?'custom':scene.layout} data-expanded={expanded||undefined} style={commandScene?undefined:grid}>
      {commandScene?<CommandGraph scenes={scenes} openScene={chooseScene} expanded={expanded} toggle={()=>toggleExpanded('command-graph')} />:<>
      <Preview key={scene.id} scene={scene} files={fileList} expanded={expanded} toggle={()=>toggleExpanded('preview')} presentation={!scene.archived&&scene.root?presentation.data:undefined} report={report} visible={!dialog&&!editorPath&&(!expanded||expanded==='preview')} />
      <Panel id="files" title="文件资源管理器" icon={<FolderOpen />} expanded={expanded} toggle={()=>toggleExpanded('files')}>
        <Files scene={scene} files={fileList} path={currentPath} setPath={path=>setFolders(value=>({...value,[projectKey]:path}))} openFile={path=>void openFile(path)} />
        {files.error&&<p className="error-text panel-message">{formatError(files.error)}</p>}
      </Panel>
      {hasProjectManagement&&<section className="notes">
        <Panel id="project" title="项目管理" expanded={expanded} toggle={()=>toggleExpanded('project')}>
          <div className="project"><FolderCode /><div className="min-w-0"><strong>{scene.name}</strong><small className="break-all">{scene.root || '等待选择目录'}</small></div>
            <button onClick={()=>setDialog('projects')}>管理项目</button></div>
          {scene.handoff&&<details className="detail-card"><summary>当前交接与卡点</summary>
            <p className="whitespace-pre-wrap break-words">{scene.handoff}</p>
          </details>}
          {latestOutput.data?.items[0]&&<button type="button" onClick={()=>setDialog('projects')}>最近产物 · {latestOutput.data.items[0].name}</button>}
        </Panel>
        <Panel id="shortcuts" title="项目入口" expanded={expanded} toggle={()=>toggleExpanded('shortcuts')}>
          {releaseUrl?<div className="shortcuts">
            <button onClick={()=>void call('open_project_release',projectScope(scene)).catch(report)}><Globe /><span className="min-w-0 break-all">{releaseUrl}</span><ArrowUpRight /></button>
          </div>:<div className="empty panel-empty"><p>暂无正式发布地址</p></div>}
        </Panel>
      </section>}</>}
      <Conversation key={scene.sessionId} scene={scene} turns={(turns.data??[]).filter(turn=>turn.status!=='queued'&&turn.status!=='steering')}
        archived={scene.archived}
        undoLayout={!scene.archived&&scene.previousLayout ? ()=>void changeLayout('undo').catch(report) : undefined}
        running={running} queued={queued} changeQueued={changeQueued} resumeQueue={resumeQueue} steerQueue={steerQueue}
        draft={draft} setDraft={changeDraft} composer={composer}
        continueFailed={latestTurn?.id&&continuation.data===latestTurn.id?()=>void continueFailed(latestTurn.id):undefined}
        continuing={continuingSession===scene.sessionId}
        consent={()=>{setError('');setDialog(localModel||connection?.hasKey?'consent':'settings')}} stop={()=>{if(running)void call('cancel_task',{sceneId:scene.id,taskId:running.id}).catch(report)}}
        preferences={preferences} change={value=>void changePreferences(value).catch(report)} choosePermission={choosePermission} command={composerCommand}
        chooseRoot={chooseRoot} openProject={openProject}
        attachments={[...draftAttachments.items,...referencedFiles]} add={draftAttachments.add}
        remove={item=>item.mime==='workspace'?editInputs({files:currentInputs.files.filter(file=>file.path!==item.name)}):draftAttachments.remove(item)}
        retry={draftAttachments.retry} attachmentsBlocked={draftAttachments.blocked||incompatibleImage}
        addFileReference={addFileReference} referenceScenes={scenes.filter(item=>item.id!==scene.id)}
        openReference={(source,trigger)=>{
          setReference({source,targetSessionId:scene.sessionId,trigger})
          setDialog('conversation-reference')
        }} dropEnabled={!scene.archived&&!dialog&&!editorPath} report={report}
        notice={incompatibleImage?'包含图片，请切换到 DeepSeek-V4.1-Flash。':notice[scene.sessionId]}
        voiceState={voiceState} voiceSeconds={voiceSeconds} voice={voiceEnabled?()=>void voice():undefined} cancelVoice={cancelVoice}
        approvalPanel={approvalPanel} approvalBlocking={!!activeApproval&&activeApproval.kind!=='patch'} openTask={openTask}
        openArchive={()=>{setArchiveSource(undefined);setDialog('archive')}} openSceneArchive={()=>setDialog('scene-manager')}
        openDispatches={()=>setDialog('collaboration')}
        openTemplateImport={commandScene?()=>setDialog('import'):undefined}
        openSceneSettings={scene.template==='code'?()=>setDialog('scene'):undefined}
        expanded={expanded} toggle={()=>toggleExpanded('session')} />
    </main> : view==='plugins' ? <DshPlugins sceneId={scene.id} sceneName={scene.name} {...{voiceEnabled,toggleVoice}}
      createPlugin={()=>void (async()=>{
        const settings=await sessionSettings.refetch()
        if(settings.isError)throw settings.error
        chooseScene(scene.id)
        if(settings.data?.preset_locked&&settings.data.agent_preset!=='cordis') {
          setArchiveSource(undefined)
          setDialog('archive')
          report('当前会话已开始，请轮换后选择「创造模式」。')
          return
        }
        if(settings.data?.agent_preset!=='cordis')await changePreferences({agent_preset:'cordis'})
        setNotice(value=>({...value,[scene.sessionId]:'在输入框描述要创建的插件。'}))
      })().catch(report)} /> : <Centers view={view} scene={scene} scenes={scenes} connection={connection} report={report} />}
    {editorPath&&<Editor key={projectKey} scene={scene} tabs={currentTabs} selected={editorPath}
      select={path=>setEditor({projectKey,path})} close={()=>setEditor(undefined)} closeTab={closeTab} report={report}
      update={file=>setTabs(value=>({...value,[projectKey]:(value[projectKey]||[]).map(item=>item.path===file.path?file:item)}))} />}
    {dialog==='scene-manager'&&<SceneManager scenes={workScenes} close={close} choose={chooseScene}
      refresh={()=>refresh('scenes')} report={report} />}
    {dialog==='import'&&<TemplateImport close={close} report={report} created={value=>{updateScene(value);chooseScene(value.id)}} />}
    {dialog==='settings'&&<Settings connection={connection} close={close} report={report} refresh={()=>void refresh('connection')} backup={()=>setDialog('backup')} update={<AppUpdate update={update} />} />}
    {dialog==='update'&&<Modal title="应用更新" close={close}><AppUpdate update={update} /></Modal>}
    {dialog==='backup'&&<Backup close={close} report={report} restored={()=>void refresh('scenes')} />}
    {dialog==='exit'&&<ExitWorkbench close={close} report={report} />}
    {dialog==='projects'&&hasProjectManagement&&<Projects scene={scene} close={close} report={report} choose={chooseRoot} updated={changeProject} />}
    {dialog==='task'&&visibleTask&&<TaskDetails scene={scene} turn={visibleTask} pending={patchList.filter(item=>item.taskId===visibleTask.id).length}
      close={close} report={report} retry={checkpoint=>{
        setRetryDrafts(value=>({...value,[scene.sessionId]:visibleTask.id}))
        setCheckpointDrafts(value=>({...value,[scene.sessionId]:checkpoint?visibleTask.id:undefined}))
        setDispatchDrafts(value=>({...value,[scene.sessionId]:undefined}))
        changeDraft(checkpoint?[draft,'继续原任务，完成剩余工作。'].filter(Boolean).join('\n'):draft?draft+'\n'+visibleTask.prompt:visibleTask.prompt)
        close()
        requestAnimationFrame(()=>composer.current?.focus())
      }} />}
    {dialog==='scene'&&<SceneForm scene={scene} close={close} report={report} layout={changeLayout} saved={value=>{updateScene(value);close()}} />}
    {dialog==='archive'&&<Archive key={scene.sessionId} source={archiveSource} scene={scene} close={close} report={report} updated={updateScene} />}
    {dialog==='collaboration'&&<Collaboration scene={scene} scenes={scenes.filter(item=>!item.archived)} close={close} report={report}
      openSource={(id,sessionId,taskId)=>chooseScene(id,'session?'+new URLSearchParams({sourceSession:sessionId,sourceTask:taskId}))} prepare={(id,text)=>{
      setDispatchDrafts(value=>({...value,[scene.sessionId]:id}))
      setRetryDrafts(value=>({...value,[scene.sessionId]:undefined}))
      changeDraft(draft?draft+'\n\n'+text:text)
      close()
      requestAnimationFrame(()=>composer.current?.focus())
    }} />}
    {dialog==='conversation-reference'&&reference&&<ConversationReference source={reference.source} quote={quoteReference} close={()=>{
      const cursor=reference.trigger.index+1
      close()
      requestAnimationFrame(()=>{
        composer.current?.focus()
        composer.current?.setSelectionRange(cursor,cursor)
      })
    }} />}
    {dialog==='full-access'&&<FullAccessDialog commandScene={commandScene} close={close} report={report}
      submit={()=>changePreferences({permission:'full-access',acknowledge:true})} />}
    {dialog==='goal'&&<ComposerTextDialog title="会话目标" label="长期任务目标" initial={preferences.goal} close={close}
      report={report} submit={goal=>changePreferences({goal})} />}
    {dialog==='feedback'&&<ComposerTextDialog title="会话反馈" label="反馈内容（保存到本地会话日志）" close={close}
      report={report} submit={body=>call('conversation_feedback',{...sessionScope,body}).then(()=>notify('已保存会话反馈'))} />}
    {dialog==='compact'&&<CompactDialog close={close} report={report} submit={()=>
      call<ConversationSettings>('compact_conversation',sessionScope).then(value=>{client.setQueryData(sessionKey,value);notify('会话上下文已压缩')})} />}
    {dialog==='consent'&&<Modal title="确认发送范围" close={close}>
      <form onSubmit={event=>{event.preventDefault();void send()}}>
      {retryDrafts[scene.sessionId]&&<p>将作为原任务的新尝试发送。附件需要重新选择。 <button type="button"
        onClick={()=>setRetryDrafts(value=>({...value,[scene.sessionId]:undefined}))}>作为新任务发送</button></p>}
      {dispatchDrafts[scene.sessionId]&&<p>此次执行关联协作派单，并计入该派单的预算。</p>}
      <p>{localModel?'发送到本机 Ollama':'发送到 DeepSeek'} · {preferences.model}。消息会使用当前会话上下文，文件和技能由 Agent 按需读取。</p>
      <p className="break-all">当前项目 · {scene.root || '未选择项目目录'}</p>
      <label className="check-label"><input type="checkbox" checked={currentInputs.outbound.includeHistory}
        onChange={event=>editInputs({outbound:{...currentInputs.outbound,includeHistory:event.target.checked}})} />发送本会话历史及其摘要</label>
      {!localModel&&<label className="check-label"><input type="checkbox" checked={currentInputs.outbound.allowToolResults}
        onChange={event=>editInputs({outbound:{...currentInputs.outbound,allowToolResults:event.target.checked}})} />允许发送本次已选文件片段和工作台工具结果。取消勾选后逐次确认</label>}
      {!!draftAttachments.items.length&&<p>随消息发送下列本地附件。文本附件合计发送最多 64 KiB 的正文。</p>}
      {running&&referencedFiles.length>0&&<p>插话发送时，新增的同项目文件只授权读取。</p>}
      <ul className="consent-files">
        {draftAttachments.items.map(item=><li key={item.id}>附件 · {item.name}</li>)}
        {currentInputs.files.map(file=><li key={file.path}>工作区 · {file.path}</li>)}
      </ul>
      <details className="space-y-2">
        <summary className="cursor-pointer">技能和 MCP 工具</summary>
        {!!skills.length&&<><h3>允许按需加载的技能</h3><div className="selection-list">{skills.map(skill=><label key={skill.id}>
          <input type="checkbox" checked={currentInputs.skills.includes(skill.id)} onChange={event=>editInputs({skills:event.target.checked?[...currentInputs.skills,skill.id]:currentInputs.skills.filter(id=>id!==skill.id)})} />{skill.name}<small>{skill.source}</small></label>)}</div></>}
        {!!connectorList.length&&<><h3>本次可申请的 MCP 工具（逐次确认）</h3><div className="selection-list">{connectorList.map(item=><label key={item.id}>
          <input type="checkbox" checked={currentInputs.connectors.includes(item.id)} onChange={event=>editInputs({connectors:event.target.checked?[...currentInputs.connectors,item.id]:currentInputs.connectors.filter(id=>id!==item.id)})} />
          {item.name}<small>{item.tools.join('、')}</small></label>)}</div></>}
      </details>
      <section className="detail-card space-y-2" aria-label="发送上下文预览">
        <h3>发送上下文预览</h3>
        {outbound.isFetching&&<p role="status">正在核对场景上下文</p>}
        {sessionSettings.isError&&<p role="alert">会话设置读取失败 <button type="button" onClick={()=>void sessionSettings.refetch()}>重试</button></p>}
        {outbound.isError&&<p role="alert">{formatError(outbound.error)} <button type="button" onClick={()=>void outbound.refetch()}>重新读取</button></p>}
        {outbound.data&&<>
          {outbound.data.checkpoint!=null&&<details><summary>原任务检查点</summary>
            <pre className="max-h-72 overflow-auto whitespace-pre-wrap">{JSON.stringify(outbound.data.checkpoint,null,2)}</pre></details>}
          {outbound.data.dispatchMaterials.map(material=><details key={material.name}>
            <summary>派单资料 · {material.name}</summary><p className="whitespace-pre-wrap">{material.body}</p>
          </details>)}
          <details><summary>身份卡 · v{outbound.data.identityRevision}</summary>
            <p className="whitespace-pre-wrap break-words">{outbound.data.identity}</p></details>
          {outbound.data.handoff&&<details><summary>当前交接</summary>
            <p className="whitespace-pre-wrap break-words">{outbound.data.handoff}</p></details>}
          {outbound.data.rules.body&&<details><summary>全局规则 · v{outbound.data.rules.revision}</summary>
            <p className="whitespace-pre-wrap break-words">{outbound.data.rules.body}</p></details>}
          {outbound.data.memories.map(memory=><details key={memory.id}>
            <summary>记忆 · {memory.title} · v{memory.revision}</summary>
            <p className="whitespace-pre-wrap break-words">{memory.text}</p>
          </details>)}
          {enqueue&&outbound.data.memories.length>0&&<p className="muted">排队期间失效、更新或与编辑后消息不再匹配的记忆会跳过。</p>}
        </>}
      </section>
      <details className="space-y-2">
        <summary className="cursor-pointer">任务目标与预算</summary>
        <div className="form-stack">
          {connection?.hasKey&&<button type="button" disabled={draftingPlan||!draft.trim()} onClick={()=>{
            if(!window.confirm('将草稿和已选文件名发送给 DeepSeek 生成任务计划？'))return
            setDraftingPlan(true)
            void call<TaskPlan>('draft_task_plan',{...sessionScope,...projectScope(scene),prompt:draft,files:currentInputs.files.map(file=>file.path)})
              .then(plan=>setProposedPlan({sessionId:scene.sessionId,draft,plan})).catch(report).finally(()=>setDraftingPlan(false))
          }}>{draftingPlan?'正在生成计划':'让 AI 草拟计划'}</button>}
          {proposedPlan?.sessionId===scene.sessionId&&proposedPlan.draft===draft&&<section className="detail-card">
            <p>{proposedPlan.plan.goal}</p>
            <p className="whitespace-pre-wrap">交付物 {'\n'+proposedPlan.plan.deliverables}</p>
            <p className="whitespace-pre-wrap">验收条件 {'\n'+proposedPlan.plan.criteria}</p>
            <p>拟读取 {proposedPlan.plan.readFiles.join('、')||'无'} · 拟修改 {proposedPlan.plan.writeFiles.join('、')||'无'}</p>
            <button type="button" onClick={()=>{
              const {goal,deliverables,criteria,readFiles,writeFiles}=proposedPlan.plan
              editInputs({contract:{goal,deliverables,criteria},plan:{readFiles,writeFiles}})
              setProposedPlan(undefined)
            }}>采用任务计划</button>
          </section>}
          {currentInputs.plan&&<p>已采用计划 · 拟读取 {currentInputs.plan.readFiles.join('、')||'无'} · 拟修改 {currentInputs.plan.writeFiles.join('、')||'无'}
            {' '}<button type="button" onClick={()=>editInputs({plan:undefined})}>清除计划文件范围</button>
          </p>}
          <label>任务目标<textarea rows={2} maxLength={4096} value={currentInputs.contract.goal}
            onChange={event=>editInputs({contract:{...currentInputs.contract,goal:event.target.value}})} /></label>
          <label>预期交付物<textarea rows={2} maxLength={4096} value={currentInputs.contract.deliverables}
            onChange={event=>editInputs({contract:{...currentInputs.contract,deliverables:event.target.value}})} /></label>
          <label>验收项<textarea rows={2} maxLength={4096} value={currentInputs.contract.criteria}
            onChange={event=>editInputs({contract:{...currentInputs.contract,criteria:event.target.value}})} /></label>
          <p className="muted">每次任务最多 15 分钟或 25 次工具调用。</p>
          <label>模型调用次数上限<input type="number" min={1} max={100} step={1} value={currentInputs.limits.modelCalls??''}
            onChange={event=>editInputs({limits:{...currentInputs.limits,modelCalls:event.target.value?event.target.valueAsNumber:undefined}})} /></label>
          <label>Token 软上限<input type="number" min={1} max={10_000_000} step={1} value={currentInputs.limits.tokens??''}
            onChange={event=>editInputs({limits:{...currentInputs.limits,tokens:event.target.value?event.target.valueAsNumber:undefined}})} /></label>
        </div>
      </details>
      {error&&<p role="alert" className="error-text">{error}</p>}
      <footer className="actions"><button type="button" onClick={close}>继续编辑</button><button type="submit" className="primary"
        disabled={!outbound.data||outbound.isFetching||outbound.isError||sending.current.has(scene.sessionId)}>{enqueue?'确认并排队':'确认并发送'}</button></footer>
      </form>
    </Modal>}
    {!error&&!dialog&&!expanded&&!editorPath&&availableUpdate&&dismissedUpdate!==availableUpdate&&
      <div className="toast" role="status"><span>发现新版本 {availableUpdate}</span>
        <button type="button" onClick={()=>{setDismissedUpdate(availableUpdate);setDialog('update')}}>查看更新</button>
        <IconButton name="稍后提醒" onClick={()=>setDismissedUpdate(availableUpdate)}><X /></IconButton>
      </div>}
    {error&&<div className="toast" role="alert"><CircleAlert /><span>{error}</span><IconButton name="关闭提示" onClick={()=>setError('')}><X /></IconButton></div>}
  </div>
}

function sceneGridStyle(layout:string):CSSProperties|undefined {
  if(!layout.startsWith('{'))return
  const {rows,columns,panels} = JSON.parse(layout) as {
    rows:number; columns:number;
    panels:{id:string;row:number;column:number;rowSpan:number;columnSpan:number}[]
  }
  const cells=Array.from({length:rows},()=>Array<string>(columns).fill('.'))
  for(const panel of panels) {
    for(let row=panel.row-1;row<panel.row-1+panel.rowSpan;row++) {
      cells[row].fill(panel.id,panel.column-1,panel.column-1+panel.columnSpan)
    }
  }
  return {
    '--scene-columns':columns,
    '--scene-rows':rows,
    '--scene-areas':cells.map(row=>'"'+row.join(' ')+'"').join(' '),
  } as CSSProperties
}

function ExitWorkbench({close,report}:{close:()=>void;report:(value:unknown)=>void}) {
  const summary=useQuery({
    queryKey:['exit-summary'],queryFn:()=>call<{running:number;pending:number}>('exit_summary'),refetchInterval:1000,
  })
  const [stopping,setStopping]=useState(false)
  return <Modal title="退出场景工作台" close={close}>
    {summary.isPending&&<p role="status">正在读取运行状态</p>}
    {summary.isError&&<p role="alert">无法读取状态 <button type="button" onClick={()=>void summary.refetch()}>重试</button></p>}
    {summary.data&&<>
      <p>正在执行 {summary.data.running} 项，待确认 {summary.data.pending} 项。</p>
      <footer className="actions"><button type="button" onClick={close}>返回工作台</button>
        {summary.data.running>0&&<button type="button" disabled={stopping} onClick={()=>{
          setStopping(true)
          void call('stop_all').then(()=>summary.refetch()).catch(report).finally(()=>setStopping(false))
        }}>停止全部任务</button>}
        <button type="button" className="primary" disabled={summary.data.running>0}
          onClick={()=>void call('exit_workbench').catch(report)}>退出</button>
      </footer>
    </>}
  </Modal>
}

function FullAccessDialog({commandScene,close,submit,report}:{
  commandScene:boolean;close:()=>void;submit:()=>Promise<unknown>;report:(error:unknown)=>void
}) {
  const [acknowledged,setAcknowledged]=useState(false)
  const [saving,setSaving]=useState(false)
  return <Modal title="确认启用完全权限？" close={()=>{if(!saving)close()}}>
    <p>{commandScene?'命令台可在当前会话中查询场景、派单和读取回执。'
      :'Agent 可以为已授权的项目文件提出修改。每次写入前需审阅差异，MCP 外发也会逐次确认。'}</p>
    <label className="check-label"><input type="checkbox" checked={acknowledged} disabled={saving}
      onChange={event=>setAcknowledged(event.target.checked)} />我已了解此权限范围，并愿意继续</label>
    <footer className="actions">
      <button type="button" disabled={saving} onClick={close}>取消</button>
      <button type="button" className="primary" disabled={!acknowledged||saving} onClick={()=>{
        setSaving(true)
        void submit().then(close).catch(error=>{report(error);setSaving(false)})
      }}>启用完全权限</button>
    </footer>
  </Modal>
}

function ComposerTextDialog({title,label,initial='',close,submit,report}:{title:string;label:string;initial?:string;close:()=>void;submit:(value:string)=>Promise<unknown>;report:(error:unknown)=>void}) {
  const [value,setValue]=useState(initial)
  const [busy,setBusy]=useState(false)
  return <Modal title={title} close={close}><form className="form-stack" onSubmit={event=>{
    event.preventDefault()
    setBusy(true)
    void submit(value).then(close).catch(report).finally(()=>setBusy(false))
  }}><label>{label}<textarea rows={5} value={value} maxLength={2600} onChange={event=>setValue(event.target.value)} /></label>
    <footer className="actions"><button type="button" onClick={close}>取消</button><button className="primary" disabled={busy}>保存</button></footer>
  </form></Modal>
}

function CompactDialog({close,report,submit}:{close:()=>void;report:(error:unknown)=>void;submit:()=>Promise<unknown>}) {
  const [busy,setBusy]=useState(false)
  return <Modal title="压缩会话" close={close}><p>DeepSeek 将把当前会话归纳为摘要，后续消息使用摘要作为上下文。完整对话仍可查看和导出。</p>
    <footer className="actions"><button disabled={busy} onClick={close}>取消</button><button disabled={busy} className="primary" onClick={()=>{
      setBusy(true)
      void submit().then(close).catch(report).finally(()=>setBusy(false))
    }}>{busy?'正在压缩':'确认压缩'}</button></footer>
  </Modal>
}

function SceneForm({scene,close,report,saved,layout}:{scene:ListedScene;close:()=>void;report:(error:unknown)=>void;saved:(scene:Scene)=>void;layout:(preset:string)=>Promise<Scene>}) {
  const [name,setName]=useState(scene.name)
  const [identity,setIdentity]=useState(scene.identity)
  const [handoff,setHandoff]=useState(scene.handoff)
  const [applyingLayout,setApplyingLayout]=useState(false)
  return <Modal title="场景设置" close={close}><form className="form-stack" onSubmit={event=>{
    event.preventDefault()
    void call<Scene>('save_scene',{sceneId:scene.id,settings:{name,identity,identityRev:scene.identityRev,handoff}}).then(saved).catch(report)
  }}><label>场景名称<input value={name} maxLength={60} required onChange={event=>setName(event.target.value)} /></label>
    <label>身份卡 · v{scene.identityRev}<textarea value={identity} rows={4} onChange={event=>setIdentity(event.target.value)} required /></label>
    <label>当前交接<textarea value={handoff} rows={3} onChange={event=>setHandoff(event.target.value)} /></label>
    <label>布局预设<select disabled={scene.archived||applyingLayout} value={sceneLayouts.some(([id])=>id===scene.layout)?scene.layout:'custom'}
      onChange={event=>{
        setApplyingLayout(true)
        void layout(event.target.value).catch(report).finally(()=>setApplyingLayout(false))
      }}>
      <option value="custom" disabled>自定义布局</option>
      {sceneLayouts.map(([id,label])=><option key={id} value={id}>{label}</option>)}
    </select></label>
    <footer className="actions"><button className="primary">保存</button></footer>
  </form></Modal>
}

type HandoffVersion = {revision:number; sessionId:string; body:string; createdAt:string}

function Archive({scene,source,close,report,updated}:{scene:Scene;source?:{sessionId:string;taskId:string};close:()=>void;report:(error:unknown)=>void;updated:(value:Scene)=>void}) {
  type RotationDraft = {revision:string;body:string}
  const [chosen,setChosen]=useState(source?.sessionId??'')
  const [restoring,setRestoring]=useState(false)
  const [archivedTask,setArchivedTask]=useState<Turn>()
  const [editing,setEditing]=useState<{expected:string|null;body:string}>()
  const [busy,setBusy]=useState(false)
  const scope={sceneId:scene.id,sessionId:scene.sessionId}
  const rotation=useQuery({
    queryKey:['rotation-draft',scene.id,scene.sessionId],
    queryFn:()=>call<RotationDraft|null>('rotation_draft',scope),
  })
  const archive=useQuery({queryKey:['archive',scene.id],queryFn:()=>call<{id:string}[]>('archived_sessions',{sceneId:scene.id})})
  const history=useQuery({queryKey:['archive-history',scene.id,chosen],enabled:!!chosen,queryFn:()=>call<Turn[]>('history',{sceneId:scene.id,archived:chosen})})
  const entries=useQuery({
    queryKey:['archive-task-entries',scene.id,chosen],enabled:!!chosen,
    queryFn:()=>call<{taskId:string;kind:string;label:string;body:string}[]>('archived_task_entries',{sceneId:scene.id,sessionId:chosen}),
  })
  const handoffs=useQuery({queryKey:['handoffs',scene.id],queryFn:()=>call<HandoffVersion[]>('handoff_versions',{sceneId:scene.id})})
  const latest=handoffs.data?.[0]?.revision
  return <><Modal title="会话归档" close={close}>
    <section className="grid gap-2" aria-label="轮换交接">
      {rotation.isLoading&&<p role="status">正在读取交接草稿</p>}
      {rotation.isError&&<button type="button" onClick={()=>void rotation.refetch()}>重新读取交接草稿</button>}
      {rotation.isSuccess&&!editing&&!rotation.data&&<button type="button" onClick={()=>
        setEditing({expected:null,body:scene.handoff})}>准备归档并新建</button>}
      {(editing||rotation.data)&&<>
        <label className="grid gap-1">新会话交接
          <textarea rows={5} disabled={busy} value={editing?.body??rotation.data?.body??''}
            onChange={event=>setEditing({expected:editing?editing.expected:rotation.data?.revision??null,body:event.target.value})} />
        </label>
        <p className="text-xs" role="status">{editing?'有未保存的修改':'交接草稿已保存'} · {new TextEncoder().encode(editing?.body??rotation.data?.body??'').length} / 4096 字节</p>
        <div className="flex flex-wrap gap-2">
          {editing&&<button type="button" disabled={busy} onClick={()=>setEditing(undefined)}>取消本次编辑</button>}
          <button type="button" disabled={busy||!editing} onClick={()=>{
            if(!editing)return
            setBusy(true)
            void call<RotationDraft>('save_rotation_draft',{...scope,...editing})
              .then(()=>{setEditing(undefined);return rotation.refetch()}).catch(report).finally(()=>setBusy(false))
          }}>保存草稿</button>
          <button type="button" disabled={busy||!!editing||!rotation.data} onClick={()=>{
            if(!rotation.data)return
            setBusy(true)
            void call<Scene>('confirm_rotation',{...scope,revision:rotation.data.revision})
              .then(value=>{updated(value);close()}).catch(report).finally(()=>setBusy(false))
          }}>确认归档并新建</button>
        </div>
      </>}
    </section>
    {!!archive.data?.length&&<label>已归档会话<select value={chosen} onChange={event=>setChosen(event.target.value)}><option value="">选择会话</option>
      {archive.data.map(item=><option key={item.id} value={item.id}>{item.id.slice(0,8)}</option>)}</select></label>}
    {history.data?.map(turn=><article className="review-item" key={turn.id} ref={element=>{
      if(element&&turn.id===source?.taskId) element.scrollIntoView({block:'center'})
    }}>
      <AttachmentGallery items={turn.attachments??[]} scope={{sceneId:scene.id,sessionId:chosen}} report={report} />
      <strong>{turn.prompt}</strong><p>{turn.reply}</p>
      <button type="button" onClick={()=>setArchivedTask(turn)}>查看任务详情</button>
      {entries.data?.filter(item=>item.taskId===turn.id).map((item,index)=><details key={index}>
        <summary>{item.kind==='artifact'?'产物':confirmationKind[item.kind]??'审批'} · {item.label}</summary>
        <p className="whitespace-pre-wrap break-words">{item.kind==='artifact'?item.body:confirmationState[item.body]??item.body}</p>
      </details>)}
    </article>)}
    {entries.isError&&<p role="alert">归档产物与审批记录读取失败 <button onClick={()=>void entries.refetch()}>重试</button></p>}
    {archive.isSuccess&&!archive.data.length&&<p className="muted">暂无已归档会话</p>}
    {!!handoffs.data?.length&&<section className="mt-4 grid gap-2">
      <h3>交接历史</h3>
      {handoffs.data.map(version=><details key={version.revision} className="detail-card">
        <summary>v{version.revision} · {version.revision===latest?'当前版本':version.createdAt}</summary>
        <p className="whitespace-pre-wrap">{version.body||'空交接'}</p>
        {version.revision!==latest&&<button type="button" disabled={restoring} onClick={()=>{
          setRestoring(true)
          void call<Scene>('restore_handoff',{sceneId:scene.id,sessionId:scene.sessionId,revision:version.revision,expected:latest})
            .then(value=>{updated(value);return handoffs.refetch()}).catch(report).finally(()=>setRestoring(false))
        }}>恢复此版本</button>}
      </details>)}
    </section>}
  </Modal>
    {archivedTask&&<TaskDetails key={archivedTask.id} scene={scene} turn={archivedTask} pending={0}
      archivedSession={chosen} close={()=>setArchivedTask(undefined)} report={report} />}
  </>
}
