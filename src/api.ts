import { Channel, invoke, isTauri } from '@tauri-apps/api/core'

export type Scene = {
  id: string; name: string; template: string; sessionId: string; identity: string; identityRev: number;
  layout: string; layoutRev: number; previousLayout: string | null; root: string | null;
  draft: string; handoff: string
}
export type ListedScene = Scene & { archived: boolean }
export type Project = { id:string; name:string; root:string; active:boolean; archived:boolean; revoked:boolean }
export type ProjectPresentation = { runtimeKind:'web'|'desktop'|null; webUrl:string|null; running:boolean; releaseUrl:string|null }
export const commandSceneId = 'command'
export type MessageAttachment = { id:string; turnId:string|null; name:string; mime:string; bytes:number }
export type ToolStep = { ordinal:number;tool:string;status:string;summary:string|null;patchId:string|null;artifact:string|null }
export type Turn = { id: string; prompt: string; reply: string; status: string; error: string | null; activity: string; createdAt: string; attachments?:MessageAttachment[];toolSteps?:ToolStep[] }
export type FileEntry = { name: string; path: string; directory: boolean; bytes: number }
export type TextFile = { path: string; body: string; baseline: string }
export type ProjectArtifact = {taskId:string;sessionId:string;name:string;body:string;digest:string}
export type ArtifactPage = {items:ProjectArtifact[];next:number|null}
export type Memory = {
  id:string; sceneId:string|null; scope:string; title:string; body:string; revision:number; enabled:boolean
  source:string|null; projectName:string|null; reviewDate:string|null; lastRecalledAt:string|null; editable:boolean; archived:boolean; conflicting:boolean
  conflictIds:string[]; similarIds:string[]
}
export type Candidate = { id: string; sceneId: string; memoryId: string; baseRev: number; before: string; body: string; state: string; source: string|null; report:string|null;
  kind:string|null; conditions:string|null; benefit:string|null }
export type Patch = { id: string; sceneId: string; taskId: string; root: string; path: string; baseline: string; before: string; body: string; state: string }
export type Skill = { id: string; name: string; description: string; source: string; revision: string; enabled?: boolean; autoUse?: boolean }
export type Audit = {
  sceneId:string|null;action:string;detail:string;createdAt:string
  actor:string|null;objectId:string|null;risk:string|null;taskId:string|null;outcome:string|null
}
export type TaskEvent = { taskId: string; sceneId: string; kind: string; text: string; offset?:number; sequence?:number }
export type OutboundContext = {
  checkpoint?:unknown;dispatchMaterials:{name:string;body:string}[];
  fingerprint:string;identityRevision:number;identity:string;handoff:string;
  rules:{revision:number;body:string};memories:{id:string;title:string;revision:number;scope:string;text:string}[]
}
export type Connection = { hasKey: boolean; runtimeReady: boolean; runtimeVersion: string; recovery?:string|null; dataDirectory?:string;
  retention:{archivedLogDays:number;auditDays:number} }
export type Permission = 'read-only' | 'workspace-write' | 'full-access'
export type ConversationUsage = { input:number; output:number; cacheRead?:number|null; cacheWrite?:number|null; rate?:number|null; contextWindow?:number|null }
export type ConversationSettings = { permission:Permission; model:string; effort:string; goal:string; plan:boolean; agent_preset:string; preset_locked:boolean; summary:string; compact_turns:number; usage?:ConversationUsage|null }
export const defaultConversation:ConversationSettings = {permission:'workspace-write',model:'deepseek-flash',effort:'high',goal:'',plan:false,agent_preset:'standard',preset_locked:false,summary:'',compact_turns:0}

export const templates = [
  { id:'code', name:'项目开发', identity:'在用户授权的项目内阅读和整理代码与文档。交付时说明改动、验证结果和待办。', layout:'mosaic' },
  { id:'docs', name:'资料整理', identity:'整理选定材料，注明结论的来源，标出缺失的证据。', layout:'vertical' },
  { id:'review', name:'个人复盘', identity:'按用户选定的维度整理事实、确认的结论与下一步。', layout:'halves' },
]
export const sceneLayouts = [
  ['mosaic','拼接布局'], ['preview-split','预览与会话并排'], ['vertical','纵向布局'],
  ['halves','双列布局'], ['mirror','镜像布局'], ['chat-wide','宽会话布局'],
] as const
export const models = [['deepseek-flash','DeepSeek-V4.1-Flash'], ['deepseek-v4-pro','DeepSeek-V4-Pro']]
export const statusLabels: Record<string,string> = { running:'执行中', cancelled:'已停止', completed:'已完成', interrupted:'已中断', failed:'执行失败', steered:'已插话' }
export const formatError = (error: unknown) => error instanceof Error ? error.message : String(error)
export const call = <T,>(command: string, args?: Record<string, unknown>) => {
  if (!isTauri()) return Promise.reject(new Error('请通过 Tauri 桌面应用打开工作台'))
  return invoke<T>(command, args)
}
export const projectScope = (scene:Scene) => ({ sceneId:scene.id, projectScope:{root:scene.root} })
export const workspaceFiles = (scene:Scene, path:string) => ({
  queryKey:['files',scene.id,scene.root,path],
  queryFn:()=>call<FileEntry[]>('list_files',{...projectScope(scene),path}),
})
export const beginTask = (task: Record<string, unknown>, fingerprint:string, onEvent: (event: TaskEvent) => void, enqueue = false, continueFailed?:string) => {
  const channel = new Channel<TaskEvent>(onEvent)
  return call<void>('start_task', { task, channel, enqueue, fingerprint, continueFailed })
}
