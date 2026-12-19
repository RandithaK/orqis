export type PageId =
  | 'assistant'
  | 'home'
  | 'workspace'
  | 'projects'
  | 'agents'
  | 'models'
  | 'orchestration'
  | 'resources'
  | 'tools'
  | 'history'
  | 'settings'
  | 'images'
  | 'automations'
  | 'integrations'

export type StepIcon = 'folder' | 'chart' | 'code' | 'shield' | 'file' | 'search' | 'brain' | 'pen'

export type StepStatus = 'pending' | 'loading' | 'running' | 'awaiting' | 'done' | 'cancelled' | 'failed' | 'skipped'

export interface Artifact {
  id: string
  name: string
  kind: 'chart' | 'pdf' | 'csv' | 'md'
  size: string
  /** Absolute path (live runs): opened with the default app, images previewed. */
  path?: string
}

/** A tool call made while running a live step (same shape as chat tool calls). */
export interface StepToolCall {
  id: string
  name: string
  title: string
  args: Record<string, unknown>
  status: 'running' | 'ok' | 'error' | 'denied'
  error?: string | null
  preview?: string
  duration_ms?: number
  files?: string[]
  files_abs?: string[]
  snapshot?: string | null
  approval?: string | null
}

export interface Step {
  id: string
  title: string
  short: string
  agentId: string
  modelId: string
  icon: StepIcon
  dependsOn: string[]
  status: StepStatus
  progress: number
  /** seconds of work at 1x simulation speed */
  workSec: number
  durationSec?: number
  tokens: number
  tokenBudget: number
  approval?: boolean
  produces?: Artifact
  // live runs only
  output?: string
  toolCalls?: StepToolCall[]
  files?: string[]
  filesAbs?: string[]
  error?: string | null
  warning?: string | null
  startedAt?: number
  finishedAt?: number
}

export type RunStatus = 'planning' | 'running' | 'awaiting' | 'done' | 'stopped' | 'failed'

export interface Run {
  id: string
  title: string
  prompt: string
  steps: Step[]
  status: RunStatus
  elapsed: number
  artifacts: Artifact[]
  startedAt: string
  // live runs only
  live?: boolean
  conversationId?: string
  messageId?: string
  error?: string | null
  final?: string
  createdTs?: number
  finishedTs?: number | null
  planSec?: number | null
  estimate?: RouteEstimate | null
}

/** Expected time of a plan: model generation plus model switches. */
export interface PlanCost {
  total_s: number
  load_s: number
  exec_s: number
  switches: number
  steps: { step_id: string; label: string; model_id: string; load_s: number; exec_s: number; evicted: string[] }[]
}

/** The router's plan for a run vs the static + LRU baseline, and what actually happened. */
export interface RouteEstimate {
  router: 'static' | 'greedy' | 'adaptive'
  policy: string
  plan: PlanCost
  baseline: PlanCost
  baseline_label: string
  actual?: { switches: number; load_s: number; hidden_load_s?: number }
}

export interface Message {
  id: string
  role: 'user' | 'assistant'
  content: string
  /** full text while streaming; content grows toward it */
  target?: string
  time: string
  runId?: string
  routedTo?: { modelId: string; reason: string }
  attachments?: string[]
}

export type Residency = 'loaded' | 'loading' | 'unloading' | 'on-demand'

export interface Model {
  id: string
  name: string
  params: string
  base: string
  quant: string
  sizeGB: number
  memGB: number
  ctx: number
  caps: string[]
  tokS: number
  ttftMs: number
  loadSec: number
}

export interface CatalogModel {
  id: string
  name: string
  publisher: string
  params: string
  quant: string
  sizeGB: number
  ctx: number
  caps: string[]
  downloads: string
}

export interface Agent {
  id: string
  name: string
  role: 'Planner' | 'Executor' | 'Reviewer' | 'Custom'
  description: string
  instructions: string
  modelId: string
  tools: string[]
  active: boolean
  builtin: boolean
}

export type LogLevel = 'info' | 'route' | 'tool' | 'warn' | 'error' | 'ok'

export interface LogEntry {
  id: string
  time: string
  level: LogLevel
  source: string
  msg: string
}

export type Permission = 'allow' | 'ask' | 'deny'

export interface Tool {
  id: string
  name: string
  description: string
  category: 'Files' | 'Execution' | 'Analysis' | 'Output'
  permission: Permission
  destructive: boolean
  sandboxed: boolean
  enabled: boolean
}

export interface FileNode {
  name: string
  type: 'file' | 'dir'
  size?: string
  children?: FileNode[]
  generated?: boolean
}

export interface Project {
  id: string
  name: string
  folder: string
  description: string
  instructions: string
  memory: string[]
  files: FileNode[]
  updated: string
  tasks: number
}

export interface HistoryItem {
  id: string
  title: string
  kind: 'task' | 'chat'
  project: string
  date: string
  duration: string
  status: 'done' | 'stopped' | 'failed'
  agents: string[]
  models: string[]
  steps: number
  tokens: number
  log: { time: string; level: LogLevel; msg: string }[]
}
