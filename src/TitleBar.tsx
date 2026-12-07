import { useEffect, useRef, useState } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { Copy, Minus, Square, X } from 'lucide-react'
import { call, formatError } from './api'
import deepseek from './assets/web-ai/deepseek-color.png'
import doubao from './assets/web-ai/doubao-color.png'
import yuanbao from './assets/web-ai/yuanbao-color.png'
import qwen from './assets/web-ai/qwen-color.png'
import kimi from './assets/web-ai/kimi-color.png'
import appIcon from '../src-tauri/icons/icon.ico'

const providers = [
  { id:'deepseek', name:'DeepSeek', icon:deepseek },
  { id:'doubao', name:'豆包', icon:doubao },
  { id:'yuanbao', name:'腾讯元宝', icon:yuanbao },
  { id:'qwen', name:'千问', icon:qwen },
  { id:'kimi', name:'Kimi', icon:kimi },
] as const

export function TitleBar() {
  const [maximized,setMaximized] = useState(false)
  const [error,setError] = useState('')
  const opening = useRef(new Set<string>())
  const report = (reason:unknown) => setError(formatError(reason))

  useEffect(()=>{
    if(!isTauri()) return
    const window = getCurrentWindow()
    let mounted = true
    const update = () => {
      void window.isMaximized().then(value=>{ if(mounted) setMaximized(value) }).catch(()=>{})
    }
    update()
    const listening = window.onResized(update)
    void listening.catch(()=>{})
    return ()=>{
      mounted = false
      void listening.then(unlisten=>unlisten()).catch(()=>{})
    }
  },[])

  const run = (action:()=>Promise<void>) => {
    setError('')
    void action().catch(report)
  }
  const open = async (provider:string) => {
    if(opening.current.has(provider)) return
    opening.current.add(provider)
    try {
      await call('open_web_ai',{provider})
    } finally {
      opening.current.delete(provider)
    }
  }

  const control = 'h-full w-[44px] rounded-none border-0 bg-transparent p-0 text-[#a5b1c7] hover:bg-white/10 focus-visible:outline-offset-[-2px] [&>svg]:size-[13px]'
  return <>
    <header data-tauri-drag-region="deep" className="flex h-[var(--window-title-height)] select-none items-center bg-[#0e111a] pl-[9px]" aria-label="窗口标题栏">
      <div className="flex shrink-0 items-center gap-[6px] pr-[10px] text-[12px] font-medium text-[#e7ebf4]">
        <img src={appIcon} alt="" className="size-[15px]" draggable={false} />场景工作台
      </div>
      <nav aria-label="网页版 AI" className="flex items-center gap-[2px] border-l border-[#222939] pl-[5px]">
        {providers.map(({id,name,icon})=><button key={id} type="button" aria-label={name+'网页版'} title={name+'网页版'}
          onClick={()=>run(()=>open(id))}
          className="size-[26px] rounded-[5px] border-0 bg-transparent p-0 hover:bg-white/10 focus-visible:outline-offset-[-2px]">
          <img src={icon} alt="" className="size-[17px] object-contain" draggable={false} />
        </button>)}
      </nav>
      <div className="ml-auto flex h-full shrink-0">
        <button type="button" className={control} title="最小化" aria-label="最小化" onClick={()=>run(()=>getCurrentWindow().minimize())}><Minus /></button>
        <button type="button" className={control} aria-label={maximized?'向下还原':'最大化'} title={maximized?'向下还原':'最大化'} onClick={()=>run(()=>getCurrentWindow().toggleMaximize())}>{maximized?<Copy />:<Square />}</button>
        <button type="button" className={control+' hover:bg-[#c42b1c] hover:text-white'} title="关闭工作台" aria-label="关闭工作台" onClick={()=>run(()=>getCurrentWindow().close())}><X /></button>
      </div>
    </header>
    {error&&<div className="toast" role="alert"><span>{error}</span><button className="icon-button" type="button" aria-label="关闭提示" onClick={()=>setError('')}><X /></button></div>}
  </>
}
