import { useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Channel, isTauri } from '@tauri-apps/api/core'
import { call, formatError } from './api'

type UpdateInfo = { current:string; available:string|null; configured:boolean; downloaded:boolean }
type DownloadProgress = { received:number; total:number|null }
const updateKey = ['app-update'] as const
const checkInterval = 6 * 60 * 60 * 1000

export function useAppUpdate(prepareInstall:()=>Promise<void>) {
  const client = useQueryClient()
  const [progress,setProgress] = useState<DownloadProgress>()
  const latestPrepareInstall = useRef(prepareInstall)
  latestPrepareInstall.current = prepareInstall
  const install = useMutation({
    mutationFn:async (version:string)=>{
      setProgress(undefined)
      const channel = new Channel<DownloadProgress>(setProgress)
      await call('download_update',{version,progress:channel})
      client.setQueryData<UpdateInfo>(updateKey, info=>info?.available===version ? {...info,downloaded:true} : info)
      await latestPrepareInstall.current()
      return call<boolean>('install_update',{version})
    },
  })
  const status = useQuery({
    queryKey:updateKey,
    queryFn:()=>call<UpdateInfo>('check_update'),
    enabled:isTauri()&&!install.isPending,
    staleTime:checkInterval,
    refetchInterval:query=>query.state.data?.configured===false?false:checkInterval,
    refetchIntervalInBackground:true,
  })
  return {status,install,progress}
}

export function AppUpdate({update}:{update:ReturnType<typeof useAppUpdate>}) {
  const {status,install,progress} = update
  const info = status.data
  const version = info?.available
  const busy = status.isFetching || install.isPending
  const verified = info?.downloaded
  return <div className="grid gap-2">
    {info&&<p className="m-0">当前版本 {info.current} · {version
      ? '可更新到 '+version : info.configured?'已经是最新版本':'此构建未配置更新通道'}</p>}
    {status.isFetching&&<p className="m-0" role="status">正在检查更新…</p>}
    {status.isError&&<p className="error-text m-0" role="alert">{formatError(status.error)}</p>}
    {install.isError&&<p className="error-text m-0" role="alert">{formatError(install.error)}</p>}
    {install.isSuccess&&install.data===false&&verified&&<p className="m-0" role="status">更新已下载。任务和录音结束后可安装。</p>}
    {install.isPending&&<p className="m-0" role="status">{verified?'正在准备安装…': progress?.total
      ? '正在下载更新 · '+Math.min(100,Math.floor(progress.received/progress.total*100))+'%'
      : progress?'正在下载更新 · '+(progress.received/1024/1024).toFixed(1)+' MB':'正在下载并验证更新…'}</p>}
    <div className="actions">
      <button type="button" disabled={busy} onClick={()=>{install.reset();void status.refetch()}}>检查更新</button>
      {version&&<button type="button" className="primary" disabled={busy} onClick={()=>install.mutate(version)}>
        {verified?'安装并重启':'下载并安装'}
      </button>}
    </div>
  </div>
}
