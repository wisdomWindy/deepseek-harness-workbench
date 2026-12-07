import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { HashRouter, Route, Routes } from 'react-router'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { App, workbenchRoute } from './App'
import { TitleBar } from './TitleBar'
import './styles.css'

const query = new QueryClient({ defaultOptions: { queries: { retry:false, refetchOnWindowFocus:false } } })
createRoot(document.getElementById('root')!).render(
  <StrictMode><TitleBar /><QueryClientProvider client={query}><HashRouter><Routes><Route path={workbenchRoute} element={<App />} /></Routes></HashRouter></QueryClientProvider></StrictMode>,
)
