import CodeMirror from '@uiw/react-codemirror'
import { javascript } from '@codemirror/lang-javascript'
import { markdown } from '@codemirror/lang-markdown'
import { json } from '@codemirror/lang-json'
import type { DocumentTab } from './Editor'

export default function SourceEditor({ file, onChange }: { file:DocumentTab; onChange:(body:string)=>void }) {
  const language = file.path.split('.').at(-1)?.toLowerCase()
  const extension = language === 'json' ? json() : language === 'md' ? markdown()
    : ['js','jsx','ts','tsx','mjs'].includes(language || '') ? javascript({typescript:language?.startsWith('ts'),jsx:true}) : undefined
  return <CodeMirror aria-label="文件正文" autoFocus height="min(58vh, 570px)" value={file.body} onChange={onChange}
    extensions={extension ? [extension] : []} theme="dark" basicSetup={{ lineNumbers:true, foldGutter:true, highlightActiveLine:true }} />
}
