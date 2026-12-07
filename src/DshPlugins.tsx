import { useState, type ReactNode } from 'react'
import { useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { Channel } from '@tauri-apps/api/core'
import * as Dropdown from '@radix-ui/react-dropdown-menu'
import { Activity, AudioLines, ChevronDown, ChevronLeft, ChevronRight, Download, Grid2X2Plus, Info, Monitor, Package, Plus, RefreshCw, Search, Sparkles } from 'lucide-react'
import { call, formatError } from './api'
import { Markdown, Modal } from './components'
import './DshPlugins.css'

type Bundle = {name:string; version?:string; source?:string; description?:string; enabled:boolean; removable:boolean;
  official?:boolean; optional?:boolean; listedByDefault?:boolean; installed?:boolean; installTarget?:{spec:string;version:string};
  meta?:{title?:Localized;description?:Localized};
  update?:'registry'|'git'; error?:{code:string}}
type Localized = string | Record<string,string>
type MarketVersion = {version:string; install:{spec:string;registry?:string}; compatibility:{compatible:boolean};
  source:{type:string}; update:boolean}
type Entry = {name:string; title?:Localized; description?:Localized; author?:string; versions:MarketVersion[]; defaultVersion?:string; installation:{status:string}}
type Target = {spec:string;registry?:string;name?:string;version?:string;update?:'git'|'registry'}
type Inspection = {status:'accepted'|'refused';kind?:string;name?:string;version?:string;description?:string;registry?:string;host?:string;reason?:string}
type Change = {application:string; bundle?:string; pendingBuilds?:string[]; error?:{code?:string;message?:string;diagnostic?:string}}
type RuntimeStatus = {loaded:string[]; unavailable:{name:string;reason:string}[]; warnings:string[]}
type IndexPage = {entries:Entry[];total:number;nextOffset:number|null;fetchedAt:number}
type VersionList = {status:'listed';registry:string;versions:{version:string;bundle:boolean;incompatible?:unknown}[]}
  | {status:'refused';reason:string}
type PluginDocumentation = {status:'found';markdown:string} | {status:'none'}
const request = <T,>(action:string, fields:Record<string,unknown> = {}, progress?:Channel<string>)=>
  call<T>('dsh_plugins',{request:{action,...fields},progress})
const label = (text?:Localized)=>typeof text==='string'?text:text?.['zh-CN']||text?.zh||text?.en||''
const stageLabels:Record<string,string>={
  checking:'正在核对版本',removing:'正在替换旧版本',installing:'正在安装依赖',
  applying:'正在保存插件配置',restoring:'正在恢复原版本',cancelling:'正在取消并恢复配置',
  'cancel-too-late':'DSH 正在应用变更，正在等待结果',
}

function PluginRow({icon,title,description,experimental,open,action}:{
  icon:ReactNode;title:string;description?:string;experimental?:boolean;open?:()=>void;action?:ReactNode
}) {
  const contents = <>
    <span className="dsh-plugin-icon">{icon}</span>
    <span className="min-w-0 flex-1">
      <span className="flex items-center gap-2 break-all font-medium">{title}
        {experimental&&<span className="dsh-plugin-badge">实验性</span>}
      </span>
      {description&&<span className="mt-0.5 block overflow-hidden text-ellipsis text-sm text-[var(--dsh-secondary)] line-clamp-2">{description}</span>}
    </span>
  </>
  return <li className="dsh-plugin-row">
    {open?<button type="button" className="dsh-plugin-row-main" onClick={open}>{contents}</button>
      :<div className="dsh-plugin-row-main">{contents}</div>}
    {action&&<div className="dsh-plugin-row-action">{action}</div>}
  </li>
}

function PluginSwitch({label,checked,disabled,toggle}:{label:string;checked:boolean;disabled?:boolean;toggle:()=>void}) {
  return <button type="button" role="switch" aria-checked={checked} aria-label={label}
    disabled={disabled} className="dsh-plugin-switch" onClick={toggle}><span /></button>
}

type PluginProps = {sceneId:string;sceneName:string;voiceEnabled:boolean;toggleVoice:()=>void;createPlugin:()=>void}

export function DshPlugins({sceneId,sceneName,voiceEnabled,toggleVoice,createPlugin}:PluginProps) {
  const client=useQueryClient()
  const [tab,setTab]=useState<'installed'|'discover'>('installed')
  const [more,setMore]=useState(false)
  const [adding,setAdding]=useState(false)
  const [indexSettings,setIndexSettings]=useState(false)
  const [discoverPreference,setDiscoverPreference]=useState(()=>localStorage.getItem('dsh-plugin-discover'))
  const [builtin,setBuiltin]=useState(false)
  const [index,setIndex]=useState('')
  const [source,setSource]=useState('')
  const [term,setTerm]=useState('')
  const [query,setQuery]=useState('')
  const [spec,setSpec]=useState('')
  const [pending,setPending]=useState<{target:Target;info:Inspection}>()
  const [detail,setDetail]=useState<{entry:Entry;url:string;version:string}>()
  const [bundleDetail,setBundleDetail]=useState<Bundle>()
  const [removeBundle,setRemoveBundle]=useState<Bundle>()
  const [busy,setBusy]=useState(false)
  const [message,setMessage]=useState('')
  const [error,setError]=useState('')
  const [enable,setEnable]=useState('')
  const [requestId,setRequestId]=useState('')
  const [stage,setStage]=useState('')
  const [cancelling,setCancelling]=useState(false)
  const [builds,setBuilds]=useState<string[]>([])
  const [runtimeStatus,setRuntimeStatus]=useState<RuntimeStatus>()
  const [updateBundle,setUpdateBundle]=useState<Bundle>()
  const [savingAccess,setSavingAccess]=useState(false)
  const [accessError,setAccessError]=useState('')
  const access=useQuery({queryKey:['desktop-access',sceneId],queryFn:()=>call<boolean>('desktop_access',{sceneId})})
  const core=useQuery({queryKey:['dsh-plugin-core-report'],enabled:builtin,retry:false,
    queryFn:()=>call<{version:string;checked:boolean;issue?:string;packages:Record<string,string>}>('runtime_report')})
  const indexes=useQuery({queryKey:['dsh-plugin-indexes'],queryFn:()=>request<string[]>('indexes')})
  const discoverEnabled=discoverPreference===null?!!indexes.data?.length:discoverPreference==='on'
  const installed=useQuery({queryKey:['dsh-installed-plugins'],queryFn:()=>request<Bundle[]>('installed')})
  const selected=indexes.data?.includes(index)?index:indexes.data?.[0]??''
  const discovery=useInfiniteQuery({
    queryKey:['dsh-plugin-discovery',selected,query],enabled:discoverEnabled&&tab==='discover'&&!!selected,
    initialPageParam:{offset:0,fetchedAt:undefined as number|undefined},
    queryFn:({pageParam})=>request<IndexPage>('search',{url:selected,text:query,...pageParam}),
    getNextPageParam:last=>last.nextOffset===null?undefined:{offset:last.nextOffset,fetchedAt:last.fetchedAt},
  })
  const versions=useQuery({
    queryKey:['dsh-registry-versions',updateBundle?.name,updateBundle?.version],enabled:!!updateBundle,
    queryFn:()=>request<VersionList>('versions',{name:updateBundle?.name}),retry:false,
  })
  const official = installed.data?.filter(bundle=>bundle.official||bundle.optional)??[]
  const imported = installed.data?.filter(bundle=>!bundle.official&&!bundle.optional)??[]
  const perform=async (work:()=>Promise<void>)=>{
    setBusy(true)
    setMessage('')
    setError('')
    try { await work() } catch (reason) { setError(formatError(reason)) }
    finally { setBusy(false) }
  }
  const inspect=(target:Target)=>void perform(async()=>{
    const info=await request<Inspection>('inspect',{spec:target.spec,registry:target.registry})
    if(info.status!=='accepted') throw new Error(info.reason||'DSH 无法识别此安装来源')
    setBuilds([])
    setAdding(false)
    setPending({target,info})
  })
  const change=async (action:string, fields:Record<string,unknown>, progress?:Channel<string>)=>{
    const reply=await request<Change|{result:Change}>(action,fields,progress)
    const result='result' in reply?reply.result:reply
    await installed.refetch()
    void client.invalidateQueries({queryKey:['dsh-plugin-discovery']})
    if(result.pendingBuilds?.length) {
      setBuilds(result.pendingBuilds)
      return false
    }
    if(result.application==='failed') throw new Error(result.error?.message||result.error?.diagnostic||result.error?.code||'DSH 插件操作失败')
    setRuntimeStatus(undefined)
    setMessage(result.application==='cancelled'?'操作已取消':
      result.application==='restart-required'&&action!=='install'?'已保存，插件运行时将在使用时加载新配置':'插件配置已更新')
    if(action==='install'&&result.bundle) setEnable(result.bundle)
    return true
  }
  const confirm=()=>void perform(async()=>{
    if(!pending)return
    const {target,info}=pending
    const byName=info.name&&info.version&&info.kind==='registry'
    const requestId=crypto.randomUUID()
    setRequestId(requestId)
    setStage(target.update?'checking':'installing')
    const progress = new Channel<string>(next=>{
      setStage(next)
      if(next==='cancel-too-late')setCancelling(false)
    })
    try {
      const done=await change(target.update?'update':'install',{
        name:target.name,version:target.version,spec:byName?info.name+'@'+info.version:target.spec,
        gitSpec:target.update==='git'?target.spec:undefined,registry:info.registry??target.registry,
        requestId,approvedBuilds:builds.length?builds:undefined,
      },progress)
      if(done) {setPending(undefined);setBuilds([])}
    } finally {setRequestId('');setCancelling(false)}
  })
  const openInstall = () => {
    setError('')
    setSpec('')
    setAdding(true)
  }
  const setDesktopAccess = () => {
    setSavingAccess(true)
    setAccessError('')
    void call('set_desktop_access',{sceneId,enabled:!access.data})
      .then(()=>access.refetch()).catch(reason=>setAccessError(formatError(reason))).finally(()=>setSavingAccess(false))
  }
  const bundleRow = (bundle:Bundle,experimental=false) => {
    const title=label(bundle.meta?.title)||bundle.name
    return <PluginRow key={bundle.name} title={title} icon={<Package />} experimental={experimental}
      description={label(bundle.meta?.description)||bundle.description||bundle.version}
      open={()=>setBundleDetail(bundle)}
      action={bundle.installTarget&&!bundle.installed&&!bundle.enabled
        ? <button type="button" disabled={busy} onClick={()=>inspect({spec:bundle.installTarget!.spec})}>安装</button>
        : <PluginSwitch label={title} checked={bundle.enabled} disabled={busy}
          toggle={()=>void perform(async()=>{await change('toggle',{name:bundle.name,enabled:!bundle.enabled})})} />} />
  }
  const enabledDetail=bundleDetail&&installed.data?.find(bundle=>bundle.name===bundleDetail.name)
  const showDetail=!!(builtin||bundleDetail)
  const refreshPage=()=>void perform(async()=>{
    await Promise.all([installed.refetch(),indexes.refetch()])
    if(tab==='discover')await client.resetQueries({queryKey:['dsh-plugin-discovery',selected,query]})
  })
  const toggleDiscover=()=>{
    const next=discoverEnabled?'off':'on'
    localStorage.setItem('dsh-plugin-discover',next)
    setDiscoverPreference(next)
    if(discoverEnabled)setTab('installed')
  }

  return <main className="dsh-plugin-page">
    <div className="dsh-plugin-content">
      {showDetail||more ? <header className="dsh-plugin-header">
        <div className="flex items-center gap-3">
          <button type="button" className="dsh-plugin-quiet" aria-label="返回插件列表"
            onClick={()=>{if(showDetail){setBuiltin(false);setBundleDetail(undefined);setRuntimeStatus(undefined)}else setMore(false)}}>
            <ChevronLeft />
          </button>
          <h1>{builtin?'Agent 循环':bundleDetail?(label(bundleDetail.meta?.title)||bundleDetail.name):'实验性插件'}</h1>
        </div>
      </header> : <header className="dsh-plugin-header">
        <div>
          <h1>插件</h1>
          <p className="dsh-plugin-subtitle">安装、启用和配置插件
            <button type="button" className="dsh-plugin-quiet" aria-label="插件说明"
              onClick={()=>void perform(async()=>{setRuntimeStatus(await request<RuntimeStatus>('runtimeStatus'))})}
              title="检查已启用插件的运行状态"><Info /></button>
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-4">
          <button type="button" className="dsh-plugin-outline" disabled={busy||installed.isFetching} onClick={refreshPage}>
            <RefreshCw className={busy||installed.isFetching?'animate-spin':undefined} />刷新
          </button>
          <div className="dsh-plugin-add" role="group" aria-label="添加插件">
            <button type="button" onClick={openInstall} disabled={busy}><Plus />添加插件</button>
            <Dropdown.Root>
              <Dropdown.Trigger className="dsh-plugin-add-more" aria-label="选择添加方式" disabled={busy}><ChevronDown /></Dropdown.Trigger>
              <Dropdown.Portal><Dropdown.Content className="dsh-plugin-dropdown" align="end" sideOffset={5}>
                <Dropdown.Item onSelect={openInstall}><Download /><span>安装已有插件<small>使用 npm、Git 地址或本地路径安装</small></span></Dropdown.Item>
                <Dropdown.Item onSelect={createPlugin}><Sparkles /><span>创建插件<small>在创造模式中描述要实现的功能</small></span></Dropdown.Item>
              </Dropdown.Content></Dropdown.Portal>
            </Dropdown.Root>
          </div>
        </div>
      </header>}
      {!showDetail&&!more&&discoverEnabled&&<nav className="dsh-plugin-tabs" aria-label="DSH 插件">
        <button type="button" aria-pressed={tab==='installed'} onClick={()=>setTab('installed')}>已安装</button>
        <button type="button" aria-pressed={tab==='discover'} onClick={()=>setTab('discover')}>发现</button>
      </nav>}
      {error&&!pending&&!adding&&!indexSettings&&!removeBundle&&<p role="alert" className="error-text">{error}</p>}
      {message&&<p role="status">{message} {enable&&<button disabled={busy} onClick={()=>void perform(async()=>{
        await change('toggle',{name:enable,enabled:true})
        setEnable('')
      })}>立即启用</button>}</p>}
      {runtimeStatus&&<section className="dsh-plugin-section" aria-label="插件运行状态">
        <h2>插件运行状态</h2>
        {!runtimeStatus.loaded.length&&!runtimeStatus.unavailable.length&&<p>当前没有已启用的插件组合包。</p>}
        {runtimeStatus.loaded.length>0&&<p>已加载 {runtimeStatus.loaded.join('、')}</p>}
        {runtimeStatus.unavailable.map(item=><p key={item.name} role="alert">{item.name} · {item.reason}</p>)}
        {runtimeStatus.warnings.map(warning=><pre key={warning} className="whitespace-pre-wrap">{warning}</pre>)}
      </section>}
      {builtin ? <section className="dsh-plugin-section">
        {core.isPending&&<p role="status">正在验证运行时</p>}
        {core.isError&&<p role="alert">{formatError(core.error)}</p>}
        {core.data&&<p>{core.data.checked?'运行时检查通过':core.data.issue} · DSH {core.data.version}</p>}
        {core.data?.packages['@deepseek-ai/dsh-agent-loop']&&<p>Agent 循环版本 {core.data.packages['@deepseek-ai/dsh-agent-loop']}</p>}
        <button type="button" className="dsh-plugin-outline" disabled={core.isFetching} onClick={()=>void core.refetch()}><RefreshCw />重新检查</button>
      </section> : bundleDetail ? <section className="dsh-plugin-section">
        <p className="break-all text-[var(--dsh-secondary)]">{bundleDetail.name} {bundleDetail.version}</p>
        {bundleDetail.source&&<p className="break-all">{bundleDetail.source}</p>}
        {bundleDetail.error&&<p role="alert">{bundleDetail.error.code}</p>}
        <div className="flex flex-wrap items-center gap-2">
          {enabledDetail?.update==='registry'&&<button type="button" disabled={busy} onClick={()=>setUpdateBundle(enabledDetail)}>检查更新</button>}
          {enabledDetail?.removable&&<button type="button" disabled={busy} onClick={()=>{setError('');setRemoveBundle(enabledDetail)}}>卸载</button>}
          {enabledDetail&&<PluginSwitch label={label(bundleDetail.meta?.title)||bundleDetail.name} checked={enabledDetail.enabled}
            disabled={busy} toggle={()=>void perform(async()=>{await change('toggle',{name:enabledDetail.name,enabled:!enabledDetail.enabled})})}/>}
        </div>
        <PluginDocumentationView name={bundleDetail.name} version={bundleDetail.version??''} />
      </section> : tab==='installed' ? <>
        {!more&&<section className="dsh-plugin-section">
          <h2>内置插件配置</h2>
          <ul>
            <PluginRow icon={<Activity />} title="Agent 循环" description="查看 Agent 循环版本与运行时状态。" open={()=>setBuiltin(true)} />
          </ul>
        </section>}
        <section className="dsh-plugin-section">
          {!more&&<div className="dsh-plugin-group-head"><h2>实验性插件</h2>
            <button type="button" className="dsh-plugin-quiet" onClick={()=>setMore(true)}>更多 <ChevronRight /></button>
          </div>}
          <ul>
            <PluginRow icon={<AudioLines />} title="语音输入" experimental
              description="使用 Windows 中文语音识别转写录音，转写结果填入会话草稿。"
              action={<PluginSwitch label="语音输入" checked={voiceEnabled} toggle={toggleVoice} />} />
            <PluginRow icon={<Grid2X2Plus />} title="自定义插件索引" experimental
              description="在插件页显示「发现」，从你添加的插件索引中浏览和安装插件。"
              open={()=>{setError('');setIndexSettings(true)}}
              action={<PluginSwitch label="自定义插件索引" checked={discoverEnabled} toggle={toggleDiscover} />} />
            <PluginRow icon={<Monitor />} title="Windows 桌面操作" experimental
              description={sceneName+' · Agent 发起桌面操作请求，每次操作由你批准。'}
              action={<PluginSwitch label="Windows 桌面操作" checked={access.data===true} disabled={!access.isSuccess||savingAccess} toggle={setDesktopAccess} />} />
            {(more?official:official.filter(bundle=>bundle.listedByDefault||bundle.enabled).slice(0,4)).map(bundle=>bundleRow(bundle,true))}
          </ul>
          {(access.isError||accessError)&&<p role="alert">{accessError||formatError(access.error)}{' '}
            <button type="button" onClick={()=>void access.refetch()}>重试</button></p>}
        </section>
        {!more&&<section className="dsh-plugin-section">
          <h2>我的插件</h2>
          {installed.isPending&&<p role="status">正在读取已安装插件</p>}
          {installed.isError&&<p role="alert">{formatError(installed.error)} <button onClick={()=>void installed.refetch()}>重试</button></p>}
          {installed.isSuccess&&!imported.length&&<p className="dsh-plugin-muted">暂无已安装的插件。</p>}
          <ul>{imported.map(bundle=>bundleRow(bundle))}</ul>
        </section>}
      </> : <section className="dsh-plugin-section">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <form className="flex flex-wrap items-center gap-2" onSubmit={event=>{event.preventDefault();setQuery(term.trim())}}>
            <label className="flex items-center gap-2"><Search size={15} /><input aria-label="搜索插件" placeholder="搜索插件"
              value={term} onChange={event=>setTerm(event.target.value)} disabled={!selected}/></label>
            <button type="submit" disabled={!selected}>搜索</button>
          </form>
          <button type="button" className="dsh-plugin-outline" onClick={()=>{setError('');setIndexSettings(true)}}>管理索引</button>
        </div>
        {selected&&<select aria-label="插件索引" value={selected} onChange={event=>setIndex(event.target.value)}>
          {indexes.data?.map(url=><option key={url} value={url}>{url}</option>)}
        </select>}
        {indexes.isError&&<p role="alert">{formatError(indexes.error)} <button onClick={()=>void indexes.refetch()}>重试</button></p>}
        {discovery.isFetching&&<p role="status">正在读取插件索引</p>}
        {discovery.isError&&<p role="alert">{formatError(discovery.error)} <button onClick={refreshPage}>重试</button></p>}
        {!selected&&!indexes.isPending&&<p className="dsh-plugin-muted">添加插件索引后可以浏览和安装插件。</p>}
        {discovery.isSuccess&&discovery.data.pages[0].total===0&&<p className="dsh-plugin-muted">没有匹配的插件。</p>}
        <ul>{discovery.data?.pages.flatMap(page=>page.entries).map(entry=><PluginRow key={entry.name} icon={<Package />}
          title={label(entry.title)||entry.name} description={label(entry.description)}
          open={()=>setDetail({entry,url:selected,version:entry.defaultVersion??entry.versions[0]?.version??''})} />)}</ul>
        {discovery.hasNextPage&&<button disabled={discovery.isFetching} onClick={()=>void discovery.fetchNextPage()}>
          {discovery.isFetchingNextPage?'正在读取':'加载更多'}
        </button>}
      </section>}
    </div>
    {adding&&<Modal title="添加插件" close={()=>{if(!busy)setAdding(false)}}>
      <form className="form-stack" onSubmit={event=>{event.preventDefault();inspect({spec:spec.trim()})}}>
        <label>安装来源<input aria-label="安装来源" placeholder="npm 包名、Git 地址或本地绝对路径"
          required autoFocus value={spec} onChange={event=>setSpec(event.target.value)} /></label>
        {error&&<p role="alert">{error}</p>}
        <div className="actions"><button type="button" disabled={busy} onClick={()=>setAdding(false)}>取消</button>
          <button type="submit" className="primary" disabled={busy||!spec.trim()}>{busy?'正在检查':'继续'}</button>
        </div>
      </form>
    </Modal>}
    {indexSettings&&<Modal title="自定义插件索引" close={()=>{if(!busy)setIndexSettings(false)}}>
      <form className="form-stack" onSubmit={event=>{event.preventDefault();void perform(async()=>{
        const urls=await request<string[]>('setIndexes',{indexes:[...(indexes.data??[]),source.trim()]})
        setIndex(urls.at(-1)??'')
        setSource('')
        await indexes.refetch()
        setIndexSettings(false)
        setMore(false)
        localStorage.setItem('dsh-plugin-discover','on')
        setDiscoverPreference('on')
        setTab('discover')
      })}}>
        <label>索引地址<input aria-label="插件索引地址" placeholder="DSH 索引 JSON 或 Git 地址"
          required value={source} onChange={event=>setSource(event.target.value)} /></label>
        {indexes.data?.map(url=><div className="flex items-center justify-between gap-2" key={url}><span className="break-all">{url}</span>
          <button type="button" disabled={busy} aria-label={'移除索引 '+url} onClick={()=>void perform(async()=>{
            await request('setIndexes',{indexes:indexes.data?.filter(item=>item!==url)??[]})
            await indexes.refetch()
          })}>移除</button></div>)}
        {error&&<p role="alert">{error}</p>}
        <div className="actions"><button type="submit" className="primary" disabled={busy||indexes.isPending||!source.trim()}>添加索引</button></div>
      </form>
    </Modal>}
    {removeBundle&&<Modal title={'卸载 '+removeBundle.name} close={()=>{if(!busy)setRemoveBundle(undefined)}}>
      <p>卸载后，该插件及其工具将从工作台移除。</p>
      {error&&<p role="alert">{error}</p>}
      <div className="actions">
        <button type="button" disabled={busy} onClick={()=>setRemoveBundle(undefined)}>取消</button>
        <button type="button" disabled={busy} className="primary" onClick={()=>void perform(async()=>{
          if(await change('remove',{name:removeBundle.name}))setRemoveBundle(undefined)
        })}>{busy?'正在卸载':'确认卸载'}</button>
      </div>
    </Modal>}
    {detail&&<Modal title={label(detail.entry.title)||detail.entry.name} close={()=>setDetail(undefined)}>
      <p>{label(detail.entry.description)}</p>
      <p>{[detail.entry.author,detail.entry.name].filter(Boolean).join(' · ')}</p>
      {detail.version&&<>
        <label>说明版本 <select value={detail.version} onChange={event=>setDetail({...detail,version:event.target.value})}>
          {detail.entry.versions.map(version=><option key={version.version} value={version.version}>{version.version}</option>)}
        </select></label>
        <PluginDocumentationView name={detail.entry.name} version={detail.version} url={detail.url} />
      </>}
      {detail.entry.versions.map(version=><article key={version.version} className="detail-card">
        <strong>{version.version}</strong>
        <small> · {version.source.type==='npm'?'npm':version.source.type==='git'?'Git':version.source.type}</small>
        <p className="break-all">{version.install.spec}</p>
        <button disabled={busy||!version.compatibility.compatible||(detail.entry.installation.status!=='not-installed'&&!version.update)}
          onClick={()=>{setDetail(undefined);inspect({...version.install,name:detail.entry.name,version:version.version,update:version.update?'git':undefined})}}>
          {version.update?'更新':version.compatibility.compatible?'安装':'版本不兼容'}
        </button>
      </article>)}
    </Modal>}
    {updateBundle&&<Modal title={`更新 ${updateBundle.name}`} close={()=>setUpdateBundle(undefined)}>
      <p>已安装 {updateBundle.version}</p>
      {versions.isPending&&<p role="status">正在查询新版</p>}
      {versions.isError&&<p role="alert">{formatError(versions.error)} <button onClick={()=>void versions.refetch()}>重试</button></p>}
      {versions.data?.status==='refused'&&<p role="alert">{versions.data.reason}</p>}
      {versions.data?.status==='listed'&&(()=>{
        const {registry,versions:available}=versions.data
        if(!available.length) return <p>已是最新版本。</p>
        return available.map(version=><article key={version.version} className="detail-card">
          <strong>{version.version}</strong>
          <button disabled={busy||!version.bundle||!!version.incompatible} onClick={()=>{
            setUpdateBundle(undefined)
            setBuilds([])
            setMessage('')
            setError('')
            setPending({
              target:{spec:updateBundle.name+'@'+version.version,name:updateBundle.name,version:version.version,registry,update:'registry'},
              info:{status:'accepted',name:updateBundle.name,version:version.version,registry},
            })
          }}>{!version.bundle?'版本无组合包':version.incompatible?'版本不兼容':'选择此版本'}</button>
        </article>)
      })()}
    </Modal>}
    {pending&&<Modal title={pending.target.update?'确认更新插件':'确认安装插件'} close={()=>{if(!busy)setPending(undefined)}}>
      <p>{pending.info.name||pending.target.name} {pending.info.version||pending.target.version}</p>
      <p className="break-all">{pending.target.spec}</p>
      {pending.info.description&&<p>{pending.info.description}</p>}
      <p>{pending.info.host||pending.info.registry||pending.target.registry}</p>
      <p>确认你信任此来源。安装完成后可以在「已安装」中启用插件。</p>
      {busy&&<p role="status">{cancelling?'正在取消，等待 DSH 恢复配置':stageLabels[stage]||'正在由 DSH 处理'}</p>}
      {builds.length>0&&<section className="detail-card">
        <p>这些依赖请求运行构建脚本</p>
        <ul className="pl-5">{builds.map(name=><li key={name}>{name}</li>)}</ul>
      </section>}
      {error&&<p role="alert">{error}</p>}
      <div className="actions">
        <button disabled={busy} onClick={()=>setPending(undefined)}>返回</button>
        {requestId&&<button disabled={cancelling||stage==='cancel-too-late'} onClick={()=>{
          setCancelling(true)
          void call('cancel_dsh_plugin_install',{requestId}).catch(reason=>{setError(formatError(reason));setCancelling(false)})
        }}>{cancelling?'正在取消':pending.target.update?'取消更新':'取消安装'}</button>}
        <button className="primary" disabled={busy} onClick={confirm}>{builds.length?'允许这些脚本并重试':'确认'}</button>
      </div>
    </Modal>}
  </main>
}

function PluginDocumentationView({name,version,url}:{name:string;version:string;url?:string}) {
  const client=useQueryClient()
  const queryKey=['dsh-plugin-documentation',url??null,name,version]
  const read=(refresh=false)=>request<PluginDocumentation>(url?'marketDetail':'bundleDetail',{url,name,version,refresh})
  const document=useQuery({queryKey,queryFn:()=>read(),retry:false})
  if(document.isPending)return <p role="status">正在读取插件说明</p>
  if(document.isError)return <p role="alert">{formatError(document.error)}{' '}
    <button type="button" disabled={document.isFetching} onClick={()=>void client.fetchQuery({queryKey,queryFn:()=>read(true),retry:false}).catch(()=>{})}>重试</button>
  </p>
  if(document.data.status==='none')return null
  return <section className="detail-card"><h3>插件说明</h3><Markdown>{document.data.markdown}</Markdown></section>
}
