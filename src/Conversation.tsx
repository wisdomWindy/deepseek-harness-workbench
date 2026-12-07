import { useLayoutEffect, useRef, useState, type FormEvent, type ReactNode, type RefObject } from 'react'
import * as Menu from '@radix-ui/react-dropdown-menu'
import * as Collapsible from '@radix-ui/react-collapsible'
import * as Popover from '@radix-ui/react-popover'
import { Command } from 'cmdk'
import { useQuery } from '@tanstack/react-query'
import { ArrowDown, ArrowUp, Check, ChevronDown, ChevronRight, CircleAlert, CircleGauge, Copy, Database, Download, Ellipsis, FileText, Folder, FolderOpen, FolderPlus, Gauge, LoaderCircle, Maximize2, MessagesSquare, Mic, Minimize2, NotebookPen, Orbit, Paperclip, Play, Plus, Send, Shield, ShieldCheck, ShieldEllipsis, Square, Target, Terminal } from 'lucide-react'
import { Markdown } from './components'
import { AttachmentGallery, DropOverlay, useAttachmentDrop, type AttachmentScope, type DraftAttachment } from './Attachments'
import { QueueDock } from './QueueDock'
import { call, commandSceneId, models, statusLabels, workspaceFiles, type ConversationSettings, type FileEntry, type MessageAttachment, type Permission, type Project, type Scene, type ToolStep, type Turn } from './api'

export type ActiveTurn = { id:string; prompt:string; reply:string; activity:string[]; attachments?:MessageAttachment[]; sequence?:number }
export type ComposerCommand = 'file' | 'goal' | 'plan' | 'feedback' | 'compact' | 'permission' | 'model' | 'export'
export type ReferenceTrigger = {draft:string; index:number}
export const composerMaxLength = 16000

const commands = [
  { id:'file', label:'文件', description:'添加本地文件或图片', Icon:Paperclip },
  { id:'goal', label:'目标', description:'设置或查看长期任务目标', Icon:Target },
  { id:'plan', label:'计划', description:'进入或退出计划模式', Icon:NotebookPen },
  { id:'feedback', label:'反馈', description:'记录关于当前会话的反馈', Icon:Send },
  { id:'compact', label:'压缩', description:'压缩以上对话内容', Icon:LoaderCircle },
  { id:'permission', label:'权限', description:'切换会话权限预设', Icon:Shield },
  { id:'model', label:'模型', description:'选择本会话使用的模型', Icon:Database },
  { id:'export', label:'下载日志', description:'将当前会话内容导出为 ZIP', Icon:Download },
] as const

const presets = [
  { id:'read-only', label:'仅可查看', Icon:ShieldCheck },
  { id:'workspace-write', label:'工作区内修改', Icon:ShieldEllipsis },
  { id:'full-access', label:'完全权限', Icon:Shield },
] as const
const effortOptions = [['off','关闭'],['high','High'],['max','Max']] as const
const scrollBySession = new Map<string,number>()
const control = 'h-7 shrink-0 gap-1.5 rounded-lg border-0 bg-transparent px-2 py-0 text-[12px] text-[var(--dsh-secondary)] hover:bg-[var(--dsh-hover)] focus-visible:outline-2'
const menuSurface = 'z-20 max-h-[var(--radix-dropdown-menu-content-available-height)] overflow-auto rounded-[13px] bg-[var(--dsh-menu)] p-1 shadow-[0_8px_24px_#0007,inset_0_0_0_1px_#ffffff0b] outline-none'
const menuRow = 'flex min-h-[34px] cursor-default items-center gap-1.5 rounded-lg px-2 text-[13px] text-[var(--dsh-label)] outline-none data-[highlighted]:bg-[var(--dsh-hover)] data-[selected=true]:bg-[var(--dsh-hover)] data-[disabled]:opacity-45 data-[disabled=false]:opacity-100'

type Props = {
  scene:Scene
  archived:boolean
  undoLayout?:()=>void
  turns:Turn[]
  running?:ActiveTurn
  queued:Turn[]
  changeQueued:(id:string,prompt:string|null)=>Promise<void>
  resumeQueue:()=>Promise<void>
  steerQueue:(id?:string)=>Promise<void>
  draft:string
  setDraft:(value:string)=>void
  composer:RefObject<HTMLTextAreaElement|null>
  consent:()=>void
  continueFailed?:()=>void
  continuing:boolean
  stop:()=>void
  preferences:ConversationSettings
  change:(value:Partial<ConversationSettings> & { acknowledge?:boolean })=>void
  choosePermission:(permission:Permission)=>void
  chooseRoot:()=>Promise<void>
  openProject:(id:string)=>Promise<void>
  command:(command:ComposerCommand)=>void
  attachments:DraftAttachment[]
  add:(files:File[])=>void
  remove:(item:DraftAttachment)=>void
  retry:(item:DraftAttachment)=>void
  attachmentsBlocked:boolean
  addFileReference:(file:FileEntry)=>boolean
  referenceScenes:Scene[]
  openReference:(source:Scene, trigger:ReferenceTrigger)=>void
  dropEnabled:boolean
  report:(reason:unknown)=>void
  voiceState:string
  voiceSeconds:number
  voice?:()=>void
  cancelVoice:()=>void
  approvalPanel?:ReactNode
  approvalBlocking:boolean
  openArchive:()=>void
  openSceneArchive:()=>void
  openDispatches:()=>void
  openTemplateImport?:()=>void
  openSceneSettings?:()=>void
  openTask:(turn:Turn)=>void
  expanded:string
  toggle:()=>void
  notice?:string
}

export function Conversation({ scene, archived, undoLayout, turns, running, queued, changeQueued, resumeQueue, steerQueue, draft, setDraft, composer, consent, continueFailed, continuing, stop, preferences, change, choosePermission, chooseRoot, openProject,
  command, attachments, add, remove, retry, attachmentsBlocked, addFileReference, referenceScenes, openReference, dropEnabled, report,
  voiceState, voiceSeconds, voice, cancelVoice, approvalPanel, approvalBlocking, openArchive, openSceneArchive, openDispatches, openTemplateImport, openSceneSettings, openTask, expanded, toggle, notice }:Props) {
  const history=useRef<HTMLDivElement>(null)
  const card=useRef<HTMLFormElement>(null)
  const picker=useRef<HTMLInputElement>(null)
  const scope={sceneId:scene.id,sessionId:scene.sessionId}
  const dragging=useAttachmentDrop(dropEnabled&&!approvalBlocking,add,report)
  const follow=useRef(true)
  const [away,setAway]=useState(false)
  const [open,setOpen]=useState<'commands'|'references'|'permission'|'model'|'workspace'|'mode'|null>(null)
  const [switchingDirectory,setSwitchingDirectory]=useState(false)
  const projects=useQuery({
    queryKey:['projects',scene.id],enabled:open==='workspace',
    queryFn:()=>call<Project[]>('projects',{sceneId:scene.id}),
  })
  const directoryName=scene.root?.split(/[\\/]/).filter(Boolean).at(-1)
  const presetList=useQuery({queryKey:['agent-presets'],enabled:!archived,
    queryFn:()=>call<{id:string;label:string}[]>('agent_presets')})
  const agentPresets=presetList.data??[{id:'standard',label:'标准模式'},{id:'cordis',label:'创造模式'}]
  const modeLabel=agentPresets.find(preset=>preset.id===preferences.agent_preset)?.label??preferences.agent_preset
  const presetLocked=preferences.preset_locked||!!running||turns.length>0||queued.length>0
  const switchDirectory=(action:()=>Promise<void>)=>{
    setSwitchingDirectory(true)
    void action().catch(report).finally(()=>setSwitchingDirectory(false))
  }
  const referenceTrigger=useRef<ReferenceTrigger|null>(null)
  const [search,setSearch]=useState('')
  const [referenceDirectory,setReferenceDirectory]=useState('')
  const pickingReferences=open==='references'
  const referenceFiles=useQuery({
    ...workspaceFiles(scene,referenceDirectory),
    enabled:pickingReferences&&!!scene.root,
  })
  const referenceQuery=search.trim().toLocaleLowerCase()
  const matchedFiles=(referenceFiles.data??[]).filter(file=>file.name.toLocaleLowerCase().includes(referenceQuery))
  const matchedScenes=referenceDirectory?[]:referenceScenes.filter(source=>source.name.toLocaleLowerCase().includes(referenceQuery))
  const [slash,setSlash]=useState(false)
  const [menuWidth,setMenuWidth]=useState(360)
  const hasTurns=turns.length>0 || !!running
  const commandScene=scene.id===commandSceneId
  const preset=presets.find(item=>item.id===preferences.permission) ?? presets[1]
  const local=preferences.model.startsWith('ollama:')
  const localModels=useQuery({queryKey:['local-models'],enabled:open==='model',retry:false,
    queryFn:()=>call<string[]>('local_models')})
  const modelLabel=local?'Ollama · '+preferences.model.slice(7):models.find(([id])=>id===preferences.model)?.[1]
  const usage=preferences.usage
  const inputTokens=usage ? (usage.input||0)+(usage.cacheRead??0)+(usage.cacheWrite??0) : 0
  const voiceBusy=['录音中','转写中','正在启动录音'].includes(voiceState)
  const canSend=!!(draft.trim()||attachments.length)&&!attachmentsBlocked&&!voiceBusy&&!switchingDirectory&&!continuing
  const canContinue=!!continueFailed&&!running&&!queued.length&&!draft.trim()&&!attachments.length
    &&!attachmentsBlocked&&!voiceBusy&&!switchingDirectory&&!open
  const primaryLabel=continuing?'正在继续':canContinue?'继续':running||queued.length?'排队发送':'发送消息'
  const visibleTurns=turns.filter(turn=>turn.id!==running?.id)
  const steering=queued.some(turn=>turn.status==='steering')
  const runningRecord=turns.find(turn=>turn.id===running?.id)
  const runningTurn=running&&<ThreadTurn key={running.id} prompt={running.prompt} reply={running.reply} status="running" activity={running.activity}
    attachments={running.attachments??runningRecord?.attachments} steps={runningRecord?.toolSteps} scope={scope} report={report}
    details={runningRecord?()=>openTask(runningRecord):undefined} />
  const title=commandScene?'AI · 命令':visibleTurns.find(turn=>turn.prompt.trim())?.prompt.split('\n')[0] || running?.prompt.split('\n')[0] || '常驻会话'
  const scrollBottom=()=>{ if(history.current) history.current.scrollTop=history.current.scrollHeight }

  useLayoutEffect(()=>{
    const element=history.current
    if(!element) return
    const position=scrollBySession.get(scene.sessionId)
    if(position==null) scrollBottom()
    else element.scrollTop=position
    follow.current=element.scrollHeight-element.scrollTop-element.clientHeight<48
    setAway(!follow.current)
  },[scene.sessionId,hasTurns])
  useLayoutEffect(()=>{if(follow.current) scrollBottom()},[running?.reply,running?.activity.length,turns.length,approvalBlocking,!!approvalPanel])
  useLayoutEffect(()=>{
    const element=card.current
    if(!element) return
    const observer=new ResizeObserver(()=>setMenuWidth(element.getBoundingClientRect().width))
    observer.observe(element)
    return ()=>observer.disconnect()
  },[approvalBlocking,archived])
  useLayoutEffect(()=>{
    const input=composer.current
    if(!input) return
    input.style.height='36px'
    input.style.height=Math.min(Math.max(36,input.scrollHeight),224)+'px'
  },[draft,composer,menuWidth,approvalBlocking])

  const disabledCommand=(id:ComposerCommand)=>!!running && ['plan','compact','permission','model','goal'].includes(id)
  const runCommand=(id:ComposerCommand, consume=false)=>{
    if(disabledCommand(id)) return
    if(consume) setDraft('')
    if(id==='permission'||id==='model') {
      setOpen(id)
      return
    }
    setOpen(null)
    if(id==='file') {
      picker.current?.click()
      return
    }
    command(id)
  }
  const submit=(event:FormEvent)=>{
    event.preventDefault()
    const token=draft.trim().match(/^\/([^\s]+)$/)?.[1]
    const action=commands.find(item=>item.id===token || item.label===token)
    if(action) {runCommand(action.id,true);return}
    if(canSend) consent()
  }
  const openCommands=(fromSlash:boolean)=>{
    setSearch('')
    setSlash(fromSlash)
    setOpen('commands')
  }
  const closePicker=()=>setOpen(current=>current==='commands'||current==='references'?null:current)
  const selectSceneReference=(source:Scene)=>{
    const trigger=referenceTrigger.current
    closePicker()
    if(trigger&&draft===trigger.draft) openReference(source,trigger)
  }
  const browseReferenceDirectory=(path:string)=>{
    setReferenceDirectory(path)
    setSearch('')
  }
  const selectFileReference=(file:FileEntry)=>{
    if(file.directory) {
      browseReferenceDirectory(file.path)
      return
    }
    const trigger=referenceTrigger.current
    if(!trigger||draft!==trigger.draft||!addFileReference(file)) return
    setDraft(draft.slice(0,trigger.index)+draft.slice(trigger.index+1))
    closePicker()
    requestAnimationFrame(()=>{
      composer.current?.focus()
      composer.current?.setSelectionRange(trigger.index,trigger.index)
    })
  }
  const closeFocus=(event:Event)=>{
    event.preventDefault()
    if(document.activeElement===document.body) {
      composer.current?.focus()
      const trigger=referenceTrigger.current
      if(trigger&&composer.current?.value===trigger.draft) {
        composer.current.setSelectionRange(trigger.index+1,trigger.index+1)
      }
    }
    referenceTrigger.current=null
  }
  const renderMenuItems=(rows:typeof commands[number][])=>rows.map(({id,label,description,Icon})=>
    <Command.Item key={id} value={id} keywords={[label]} className={menuRow} disabled={disabledCommand(id)}
      onSelect={()=>runCommand(id,slash)}>
      <Icon className="size-3.5 text-[var(--dsh-secondary)]" /><span>{label}</span><small className="text-[11px] text-[var(--dsh-secondary)]">{id}</small>
      <span className="ml-auto hidden text-right text-[11px] text-[var(--dsh-secondary)] @min-[365px]:block">{description}</span>
    </Command.Item>)

  return <section className="panel panel-session bg-[var(--dsh-canvas)] text-[var(--dsh-label)]" data-expanded={expanded==='session'}>
    <header className="flex min-h-9 shrink-0 items-center justify-between gap-2 border-b border-[var(--dsh-border)] px-3">
      <div className="flex min-w-0 items-center gap-2">
        <h2 className="truncate text-[13px] font-medium" title={title}>{title}</h2>
      </div>
      <div className="flex shrink-0 items-center gap-1">
        <Menu.Root>
          <Menu.Trigger asChild><button type="button" className={control} aria-label="会话操作"><Ellipsis className="size-4" /></button></Menu.Trigger>
          <Menu.Portal><Menu.Content align="end" className={menuSurface} sideOffset={5}>
            <Menu.Item className={menuRow} onSelect={openArchive}>已归档会话</Menu.Item>
            <Menu.Item className={menuRow} onSelect={openSceneArchive}>场景归档管理</Menu.Item>
            {openSceneSettings&&<Menu.Item className={menuRow} onSelect={openSceneSettings}>场景设置</Menu.Item>}
            {openTemplateImport&&<Menu.Item className={menuRow} onSelect={openTemplateImport}>导入场景模板</Menu.Item>}
            <Menu.Item className={menuRow} onSelect={openDispatches}>协作记录</Menu.Item>
            <Menu.Item className={menuRow} onSelect={()=>command('export')}><Download className="size-3.5" />下载日志</Menu.Item>
            <Menu.Item className={menuRow} onSelect={()=>command('feedback')}><Send className="size-3.5" />反馈</Menu.Item>
          </Menu.Content></Menu.Portal>
        </Menu.Root>
        <button type="button" className={control} onClick={toggle} aria-label={expanded==='session'?'还原面板':'展开常驻会话'}>
          {expanded==='session'?<Minimize2 className="size-3.5" />:<Maximize2 className="size-3.5" />}
        </button>
      </div>
    </header>
    <div className={'relative flex min-h-0 flex-1 flex-col '+(!hasTurns?'justify-center':'')}>
      {hasTurns&&<div className="min-h-0 flex-1 overflow-y-auto overscroll-contain" ref={history} onScroll={event=>{
        const element=event.currentTarget
        follow.current=element.scrollHeight-element.scrollTop-element.clientHeight<48
        setAway(!follow.current)
        scrollBySession.set(scene.sessionId,element.scrollTop)
      }}>
        <div className="mx-auto w-[calc(100%-32px)] max-w-[642px] py-4">
          {turns.map(turn=>turn.id===running?.id?runningTurn:<ThreadTurn key={turn.id} prompt={turn.prompt} reply={turn.reply} status={turn.status} activity={JSON.parse(turn.activity) as string[]} error={turn.error} details={turn.status==='steered'?undefined:()=>openTask(turn)}
            attachments={turn.attachments} steps={turn.toolSteps} scope={scope} report={report} />)}
          {running&&!turns.some(turn=>turn.id===running.id)&&runningTurn}
        </div>
      </div>}
      {visibleTurns.length>1&&<nav aria-label="会话消息定位" className="absolute top-0 right-1 bottom-32 hidden w-3 flex-col items-end justify-center gap-[6px] min-[1000px]:flex">
        {visibleTurns.map((turn,index)=><button type="button" key={turn.id} className="h-0.5 w-2 rounded border-0 bg-[#85858b]/45 p-0 hover:w-3 hover:bg-white"
          aria-label={`定位第 ${index+1} 条消息`} onClick={()=>history.current?.querySelectorAll('article')[turns.indexOf(turn)]?.scrollIntoView({block:'start'})} />)}
      </nav>}
      <div className="relative mx-auto w-[calc(100%-32px)] max-w-[712px] shrink-0 pb-1">
        {away&&<button type="button" aria-label="回到底部" className="absolute -top-8 right-0 size-7 rounded-full border-0 bg-[var(--dsh-chip)] p-0" onClick={scrollBottom}><ArrowDown className="size-3.5" /></button>}
        {notice&&<p role="status" className="mb-1.5 rounded-lg bg-[var(--dsh-subtle)] px-2 py-1 text-xs text-[var(--dsh-secondary)]">{notice}</p>}
        {undoLayout&&<div className="mb-1.5 flex items-center justify-between rounded-lg bg-[var(--dsh-subtle)] px-2 py-1 text-xs text-[var(--dsh-secondary)]">
          <span role="status">场景布局已更新</span>
          <button type="button" className={control} onClick={undoLayout}>撤销布局</button>
        </div>}
        {!approvalBlocking&&<QueueDock items={queued} scope={scope} running={!!running} change={changeQueued} resume={resumeQueue} steer={steerQueue} report={report} />}
        {!archived&&<div className="mb-1.5 flex min-w-0 items-center gap-1 px-1" aria-label="会话上下文">
          <Menu.Root open={open==='workspace'} onOpenChange={value=>setOpen(current=>value?'workspace':current==='workspace'?null:current)}>
            <Menu.Trigger asChild><button type="button" className={control+' min-w-0 max-w-[58%] shrink bg-[var(--dsh-subtle)]'}
              disabled={!!running||switchingDirectory} title={scene.root??'选择工作目录'}
              aria-label={directoryName?'工作目录 '+directoryName:'选择工作目录'}>
              {directoryName?<FolderOpen className="size-4" />:<Folder className="size-4" />}
              <span className="min-w-0 truncate">{directoryName??'选择工作目录'}</span><ChevronDown className="size-3" />
            </button></Menu.Trigger>
            <Menu.Portal><Menu.Content side="bottom" align="start" sideOffset={5} className={menuSurface+' w-60'}>
              {projects.isPending&&<Menu.Item className={menuRow} disabled>正在读取工作目录</Menu.Item>}
              {projects.isError&&<Menu.Item className={menuRow} onSelect={event=>{event.preventDefault();void projects.refetch()}}>重试读取工作目录</Menu.Item>}
              <Menu.RadioGroup value={scene.root??''} onValueChange={root=>{
                const project=projects.data?.find(item=>item.root===root)
                if(project&&root!==scene.root)switchDirectory(()=>openProject(project.id))
              }}>
                {projects.data?.filter(project=>!project.archived&&!project.revoked).map(project=>
                  <Menu.RadioItem className={menuRow} key={project.id} value={project.root} title={project.root}>
                    <Folder className="size-4" /><span className="min-w-0 flex-1 truncate">{project.name}</span>
                    <Menu.ItemIndicator><Check className="size-3" /></Menu.ItemIndicator>
                  </Menu.RadioItem>)}
              </Menu.RadioGroup>
              <Menu.Item className={menuRow} onSelect={()=>switchDirectory(chooseRoot)}><FolderPlus className="size-4" />选择本地文件夹…</Menu.Item>
            </Menu.Content></Menu.Portal>
          </Menu.Root>
          <Menu.Root open={open==='mode'} onOpenChange={value=>setOpen(current=>value?'mode':current==='mode'?null:current)}>
            <Menu.Trigger asChild><button type="button" className={control} aria-label={'Agent 预设 '+modeLabel}>
              <Orbit className="size-4" />{modeLabel}<ChevronDown className="size-3" />
            </button></Menu.Trigger>
            <Menu.Portal><Menu.Content side="bottom" align="start" sideOffset={5} className={menuSurface+' w-64'}>
              {presetList.isError&&<Menu.Item className={menuRow} onSelect={event=>{event.preventDefault();void presetList.refetch()}}>
                重试读取自定义预设
              </Menu.Item>}
              <Menu.RadioGroup value={preferences.agent_preset} onValueChange={value=>change({agent_preset:value})}>
                {agentPresets.map(({id,label})=>
                  <Menu.RadioItem className={menuRow} key={id} value={id} disabled={presetLocked&&id!==preferences.agent_preset}>
                    <Orbit className="size-4 shrink-0" /><span className="min-w-0 flex-1 break-words">{label}
                      {id==='standard'&&<span className="block text-xs text-[var(--dsh-secondary)]">处理文件、资料和日常场景任务</span>}
                      {id==='cordis'&&<span className="block text-xs text-[var(--dsh-secondary)]">通过会话创建 DSH 插件和 Agent 预设</span>}
                    </span><Menu.ItemIndicator><Check className="size-3" /></Menu.ItemIndicator>
                  </Menu.RadioItem>)}
              </Menu.RadioGroup>
              {presetLocked&&<Menu.Item className={menuRow} onSelect={openArchive}>在新会话中切换预设…</Menu.Item>}
            </Menu.Content></Menu.Portal>
          </Menu.Root>
          <button type="button" className={control+' px-1.5'} disabled={!!running} aria-pressed={preferences.plan}
            aria-label="计划模式" title="计划模式" onClick={()=>command('plan')}>
            <NotebookPen className="size-4" />
          </button>
        </div>}
        {!archived&&approvalPanel}
        {archived ? <p role="status" className="px-2 py-3 text-center text-xs text-[var(--muted)]">场景已归档。还原后可以继续会话。</p> : approvalBlocking ?
          running&&<div className="flex justify-end pb-1"><button type="button" className={control} onClick={stop}><Square className="size-3" />停止生成</button></div> :
        <Popover.Root open={open==='commands'||open==='references'} onOpenChange={value=>{
          if(value) openCommands(false)
          else closePicker()
        }}>
        <Popover.Anchor asChild>
        <form ref={card} onSubmit={submit} className="relative flex w-full flex-col gap-[12px] rounded-[28px] bg-[var(--dsh-input)] p-[8px] shadow-[0_2px_10px_#0002]">
          <input ref={picker} type="file" multiple hidden aria-label="选择本地附件" onChange={event=>{
            add([...(event.currentTarget.files??[])])
            event.currentTarget.value=''
            composer.current?.focus()
          }} />
          <AttachmentGallery items={attachments} {...{scope,remove,retry,report}} />
          <textarea ref={composer} value={draft} aria-label="消息草稿" rows={1} maxLength={composerMaxLength}
            className="block min-h-[36px] w-full resize-none rounded-none border-0 bg-transparent px-[6px] pt-[4px] pb-0 text-[14px] leading-[24px] outline-none placeholder:text-[var(--dsh-secondary)]"
            placeholder={attachments.length?'':queued.length
              ? steering?'正在插话发送…':running?'Cmd/Ctrl+Enter 插话发送全部排队消息':'Cmd/Ctrl+Enter 继续发送排队消息'
              : '发消息或创建任务，/ 调用指令，@ 文件或会话'}
            onPaste={event=>{
              const files=[...event.clipboardData.files]
              if(files.length) {
                event.preventDefault()
                add(files)
              }
            }}
            onChange={event=>{
              const value=event.target.value
              setDraft(value)
              if((event.nativeEvent as InputEvent).isComposing) return
              if(value==='/') openCommands(true)
              const cursor=event.currentTarget.selectionStart
              if((event.nativeEvent as InputEvent).data?.endsWith('@')&&/(?:^|\s)@$/.test(value.slice(0,cursor))) {
                referenceTrigger.current={draft:value,index:cursor-1}
                browseReferenceDirectory('')
                setOpen('references')
              }
            }}
            onKeyDown={event=>{
              if(event.key!=='Enter'||event.shiftKey||event.altKey||event.nativeEvent.isComposing||event.nativeEvent.keyCode===229) return
              if(event.ctrlKey||event.metaKey) {
                if(!draft.trim()&&!attachments.length&&queued.length&&!voiceBusy&&!open) {
                  event.preventDefault()
                  if(!event.repeat&&!steering) void (running?steerQueue():resumeQueue()).catch(report)
                }
                return
              }
              event.preventDefault()
              event.currentTarget.form?.requestSubmit()
            }} />
          {voiceState&&<div role="status" className="flex items-center gap-2 px-1 text-xs text-[var(--dsh-status)]"><Mic className="size-3.5" />{voiceState}
            {voiceState==='录音中'&&<span role="timer" aria-live="off" className="tabular-nums">
              {Math.floor(voiceSeconds/60)}:{String(voiceSeconds%60).padStart(2,'0')}
            </span>}
            {voiceBusy&&<button type="button" className={control+' ml-auto'} onClick={cancelVoice}>取消</button>}</div>}
          <div className="composer-tools flex min-h-[36px] flex-wrap items-center justify-between gap-1">
            <div className="flex items-center gap-1.5">
              <Popover.Trigger asChild><button type="button" className="size-[32px] shrink-0 rounded-full border-0 bg-[var(--dsh-chip)] p-0 text-[var(--dsh-secondary)] hover:bg-[var(--dsh-hover)]" aria-label="添加或调用指令"><Plus className="size-4" /></button></Popover.Trigger>
              <Menu.Root open={open==='permission'} onOpenChange={value=>setOpen(current=>value?'permission':current==='permission'?null:current)}>
                <Menu.Trigger asChild><button type="button" className={control+' group'} disabled={!!running} aria-label={`访问模式，当前：${preset.label}`}>
                  <preset.Icon className="size-4" strokeWidth={1.3} />
                  {preset.label}
                  <ChevronDown className="size-2.5 text-[var(--dsh-secondary)] transition-transform group-data-[state=open]:rotate-180" />
                </button></Menu.Trigger>
                <Menu.Portal><Menu.Content align="start" side="top" sideOffset={4} onCloseAutoFocus={closeFocus} className={menuSurface+' min-w-[145px]'}>
                  <Menu.RadioGroup value={preset.id} onValueChange={value=>choosePermission(value as Permission)}>
                    {presets.map(({id,label,Icon})=><Menu.RadioItem key={id} value={id} className={menuRow}>
                      <Icon className="size-3.5" strokeWidth={1.3} />{label}<Menu.ItemIndicator className="ml-auto"><Check className="size-3" /></Menu.ItemIndicator>
                    </Menu.RadioItem>)}
                  </Menu.RadioGroup>
                </Menu.Content></Menu.Portal>
              </Menu.Root>
              {voice&&<button type="button" className={control+' !px-1.5'} aria-label={voiceState==='录音中'?'结束录音':'语音输入'}
                disabled={voiceState==='转写中'||voiceState==='正在启动录音'} onClick={voice}>
                {voiceState==='录音中'?<Square className="size-3.5" />:<Mic className="size-3.5" />}
              </button>}
              {preferences.goal&&<button type="button" className={control+' !px-1.5'} onClick={()=>command('goal')} aria-label="当前目标" title={preferences.goal}><Target className="size-3.5" /></button>}
            </div>
            <div className="ml-auto flex items-center gap-1">
              <Menu.Root open={open==='model'} onOpenChange={value=>setOpen(current=>value?'model':current==='model'?null:current)}>
                <Menu.Trigger asChild><button type="button" className={control} disabled={!!running} aria-label="模型">
                  {modelLabel}<span className="text-[var(--dsh-secondary)]">{effortOptions.find(([value])=>value===preferences.effort)?.[1]}</span><ChevronDown className="size-2.5 text-[var(--dsh-secondary)]" />
                </button></Menu.Trigger>
                <Menu.Portal><Menu.Content align="end" side="top" sideOffset={5} onCloseAutoFocus={closeFocus} className={menuSurface+' min-w-44'}>
                  <Menu.Label className="px-2 py-1 text-[11px] text-[var(--dsh-secondary)]">模型</Menu.Label>
                  <Menu.RadioGroup value={preferences.model} onValueChange={model=>change({model})}>
                    {models.map(([value,label])=><Menu.RadioItem className={menuRow} key={value} value={value}>{label}<Menu.ItemIndicator className="ml-auto"><Check className="size-3" /></Menu.ItemIndicator></Menu.RadioItem>)}
                    {localModels.data?.map(name=><Menu.RadioItem className={menuRow} key={name} value={'ollama:'+name}>
                      Ollama · {name}<Menu.ItemIndicator className="ml-auto"><Check className="size-3" /></Menu.ItemIndicator></Menu.RadioItem>)}
                  </Menu.RadioGroup>
                  {localModels.isFetching&&<Menu.Label className="px-2 py-1 text-xs">正在读取 Ollama 模型</Menu.Label>}
                  {localModels.isError&&<Menu.Item className={menuRow} onSelect={event=>{
                    event.preventDefault()
                    void localModels.refetch()
                  }}>重试连接本机 Ollama</Menu.Item>}
                  {localModels.isSuccess&&!localModels.data.length&&<Menu.Label className="px-2 py-1 text-xs">Ollama 暂无本机模型</Menu.Label>}
                  {!local&&<><Menu.Separator className="my-1 h-px bg-[var(--dsh-border)]" />
                  <Menu.Label className="px-2 py-1 text-[11px] text-[var(--dsh-secondary)]">推理强度</Menu.Label>
                  <Menu.RadioGroup value={preferences.effort} onValueChange={effort=>change({effort})}>
                    {effortOptions.map(([value,label])=><Menu.RadioItem className={menuRow} key={value} value={value}>{label}<Menu.ItemIndicator className="ml-auto"><Check className="size-3" /></Menu.ItemIndicator></Menu.RadioItem>)}
                  </Menu.RadioGroup>
                  </>}
                </Menu.Content></Menu.Portal>
              </Menu.Root>
              {running&&<button type="button" aria-label="停止生成" title="停止生成"
                className="size-[32px] rounded-full border-0 bg-[var(--dsh-accent)] p-0 text-white hover:bg-[var(--dsh-accent-hover)]"
                onClick={stop}><Square className="size-3 fill-current" /></button>}
              {(!running||canSend)&&<button type={canContinue||continuing?'button':'submit'} aria-label={primaryLabel}
                title={primaryLabel} aria-busy={continuing} onClick={canContinue?continueFailed:undefined}
                className="size-[32px] rounded-full border-0 bg-[var(--dsh-accent)] p-0 text-white hover:bg-[var(--dsh-accent-hover)]"
                disabled={continuing||(!canSend&&!canContinue)}>
                {continuing?<LoaderCircle className="size-4 animate-spin" />:canContinue?<Play className="size-4 fill-current" />:<ArrowUp className="size-4" />}
              </button>}
            </div>
          </div>
        </form>
        </Popover.Anchor>
        <Popover.Portal>
          <Popover.Content side="top" sideOffset={3} align="start" collisionPadding={8} onCloseAutoFocus={closeFocus}
            aria-label={open==='references'?'引用文件或会话':'会话指令'} className={menuSurface+' @container !max-h-[var(--radix-popover-content-available-height)]'}
            style={{width:menuWidth,maxWidth:'calc(100vw - 24px)'}}>
            <Command key={open} label={pickingReferences?'引用文件或会话':'会话指令'} shouldFilter={!pickingReferences} loop onKeyDown={event=>{
              if(event.key==='Tab'&&!event.shiftKey) {
                event.preventDefault()
                event.currentTarget.querySelector<HTMLElement>('[cmdk-item][data-selected=true]')?.click()
              }
              if(event.key==='Tab'&&event.shiftKey) {
                event.preventDefault()
                setOpen(null)
              }
            }}>
              <Command.Input aria-label={open==='references'?'查找文件或会话':'筛选指令'} value={search} onValueChange={setSearch}
                placeholder={open==='references'?'查找文件或会话':'筛选指令'}
                className={open==='references'||slash||search?'mb-1 w-full rounded-lg border-0 bg-[var(--dsh-chip)] px-2 py-1.5 text-[13px] outline-none':'sr-only'} />
              <Command.List>
                {open==='references'?<>
                  {!scene.root&&<p className="px-2 py-1 text-xs text-[var(--dsh-secondary)]">请先选择工作目录</p>}
                  {scene.root&&referenceFiles.isPending&&<p role="status" className="px-2 py-1 text-xs">正在读取文件</p>}
                  {referenceFiles.isError&&<p role="status" className="px-2 py-1 text-xs">无法读取工作区文件</p>}
                  {referenceFiles.isSuccess&&!matchedFiles.length&&!matchedScenes.length&&
                    <p className="px-2 py-1 text-xs text-[var(--dsh-secondary)]">没有匹配的引用</p>}
                  <Command.Group value="workspace-files">
                    {referenceDirectory&&!referenceQuery&&<Command.Item value="workspace-parent" className={menuRow}
                      onSelect={()=>browseReferenceDirectory(referenceDirectory.split('/').slice(0,-1).join('/'))}>
                      <ArrowUp className="size-3.5" />返回上一级<span className="ml-auto truncate text-xs">{referenceDirectory}</span>
                    </Command.Item>}
                    {matchedFiles.map(file=><Command.Item key={file.path} value={'workspace:'+file.path}
                      className={menuRow} onSelect={()=>selectFileReference(file)} title={file.path}>
                      {file.directory?<FolderOpen className="size-3.5" />:<FileText className="size-3.5" />}
                      <span className="truncate">{file.name}</span>
                      {file.directory&&<ChevronRight className="ml-auto size-3.5" />}
                    </Command.Item>)}
                  </Command.Group>
                  <Command.Group value="sessions">
                    {matchedScenes.map(source=><Command.Item key={source.sessionId} value={source.sessionId}
                      className={menuRow} onSelect={()=>selectSceneReference(source)}>
                      <MessagesSquare className="size-3.5" /><span className="truncate">{source.name}</span>
                    </Command.Item>)}
                  </Command.Group>
                </>:<>
                <Command.Empty className="px-2 py-2 text-xs text-[var(--dsh-secondary)]">没有匹配的指令</Command.Empty>
                <Command.Group heading={search?undefined:'添加'} className="[&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:py-1.5 [&_[cmdk-group-heading]]:text-[11px] [&_[cmdk-group-heading]]:text-[var(--dsh-secondary)]">
                  {renderMenuItems(commands.slice(0,4))}
                </Command.Group>
                <Command.Group heading={search?undefined:'指令'} className="[&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:py-1.5 [&_[cmdk-group-heading]]:text-[11px] [&_[cmdk-group-heading]]:text-[var(--dsh-secondary)]">
                  {renderMenuItems(commands.slice(4))}
                </Command.Group>
                </>}
              </Command.List>
            </Command>
          </Popover.Content>
        </Popover.Portal>
        </Popover.Root>}
        {hasTurns&&<div className="flex min-h-[22px] flex-wrap items-center justify-center gap-x-4 pt-1 text-[11px] text-[var(--dsh-secondary)]">
          {usage?.rate!=null&&<span className="flex items-center gap-1" title="最近一步的生成速度"><Gauge className="size-3.5" />{Math.round(usage.rate)} tok/s</span>}
          {usage?.cacheRead!=null&&inputTokens>0&&<span className="flex items-center gap-1"><Database className="size-3.5" />缓存命中 {(usage.cacheRead/inputTokens*100).toFixed(1)}%</span>}
          {usage?.contextWindow ? <span className="flex items-center gap-1" title={`${inputTokens.toLocaleString()} 输入 · ${usage.output??0} 输出`}><CircleGauge className="size-3.5" />{((inputTokens+(usage.output??0))/usage.contextWindow*100).toFixed(1)}%</span>
            : <span>{visibleTurns.length} 轮</span>}
          {preferences.compact_turns>0&&<span>已压缩 {preferences.compact_turns} 轮</span>}
        </div>}
      </div>
    </div>
    {dragging&&<DropOverlay />}
  </section>
}

export function ConversationApproval({title,remaining,children,decision,allowLabel}:{
  title:string;remaining:number;children:ReactNode;decision?:(approved:boolean)=>Promise<void>;allowLabel:string
}) {
  const deciding=useRef(false)
  const [busy,setBusy]=useState(false)
  const answer=async (approved:boolean)=>{
    if(!decision||deciding.current)return
    deciding.current=true
    setBusy(true)
    try { await decision(approved) }
    finally { deciding.current=false;setBusy(false) }
  }
  return <section aria-label="会话待确认" aria-busy={busy}
    className="mb-2 overflow-hidden rounded-[20px] border border-[#c69848]/65 bg-[var(--dsh-input)] shadow-[0_2px_12px_#0003]">
    <div className="flex items-center gap-2 bg-[#c69848]/15 px-4 py-2 text-[13px] text-[var(--dsh-warn)]">
      <CircleAlert className="size-4 shrink-0" /><span role="status">等待确认</span>
      {remaining>0&&<span className="ml-auto">另有 {remaining} 项</span>}
    </div>
    <div className="max-h-[min(28vh,280px)] overflow-auto overscroll-contain px-4 py-2 text-[13px] [overflow-wrap:anywhere]">
      <h3 className="m-0 text-[15px] font-medium">{title}</h3>
      {children}
    </div>
    {decision&&<div className="flex justify-end gap-2 px-4 pt-1 pb-3">
      <button type="button" className={control} disabled={busy} onClick={()=>void answer(false)}>拒绝</button>
      <button type="button" className="primary" disabled={busy} onClick={()=>void answer(true)}>{allowLabel}</button>
    </div>}
  </section>
}

function ThreadTurn({prompt,reply,status,activity,steps,error,details,attachments,scope,report}:{
  prompt:string;reply:string;status:string;activity:string[];error?:string|null;details?:()=>void
  attachments?:MessageAttachment[];steps?:ToolStep[];scope:AttachmentScope;report:(reason:unknown)=>void
}) {
  const [copied,setCopied]=useState(false)
  return <article className="grid gap-3 [overflow-wrap:anywhere] py-3 text-[13px] leading-6">
    <AttachmentGallery items={attachments??[]} {...{scope,report}} />
    {prompt&&<div className="flex justify-end"><p className="max-w-[85%] rounded-[14px] bg-[var(--dsh-bubble)] px-3 py-2 whitespace-pre-wrap">{prompt}</p></div>}
    {!!(steps?.length||activity.length)&&<Collapsible.Root className="text-[var(--dsh-secondary)]">
      <Collapsible.Trigger className="group justify-start border-0 bg-transparent px-0 text-xs">
        <ChevronRight className="size-3 group-data-[state=open]:rotate-90" /><Terminal className="size-3.5" />{steps?.length||activity.length} 项操作
      </Collapsible.Trigger>
      <Collapsible.Content><ul className="m-0 grid gap-1 pl-7">
        {steps?.length ? steps.map(step=><li key={step.ordinal}>
          <details><summary className="cursor-pointer">{step.tool} · {step.status==='verify'?'待核对':step.status==='reviewed'?'已核对':statusLabels[step.status]||step.status}</summary>
            {step.summary&&<p>{step.summary}</p>}{step.artifact&&<p>{step.artifact}</p>}
            {step.patchId&&details&&<button type="button" className={control} onClick={details}>查看文件变更</button>}
          </details>
        </li>):activity.map((item,index)=><li key={index}>{item}</li>)}
      </ul></Collapsible.Content>
    </Collapsible.Root>}
    {reply&&<div className="[&_h1]:text-[21px] [&_h2]:text-[19px] [&_h3]:text-base [&_code]:rounded-md [&_code]:bg-[var(--dsh-chip)] [&_pre]:bg-[var(--dsh-subtle)]"><Markdown>{reply}</Markdown></div>}
    {status!=='completed'&&<div className={'text-xs '+(error?'text-[var(--dsh-error)]':'text-[var(--dsh-secondary)]')}>{statusLabels[status]||status}{error?' · '+error:''}</div>}
    {(reply||details)&&<div className="flex gap-1">
      {reply&&<button type="button" className={control+' !px-1'} title="复制回复" aria-label="复制回复" onClick={()=>{
        void navigator.clipboard.writeText(reply).then(()=>setCopied(true)).catch(()=>setCopied(false))
      }}>{copied?<Check className="size-3.5" />:<Copy className="size-3.5" />}</button>}
      {details&&<button type="button" className={control+' !px-1'} title="任务详情" aria-label="任务详情" onClick={details}><Ellipsis className="size-4" /></button>}
    </div>}
  </article>
}
