import type { Agent, CatalogModel, HistoryItem, Model, Project, Step, Tool } from './types'

// Demo-mode stand-ins for the three real Qwen3 roles, with numbers measured on an RTX 5070 Laptop GPU.
export const MODELS: Model[] = [
  { id: 'small', name: 'Qwen3 1.7B', params: '1.7B', base: 'Qwen3 1.7B', quant: 'Q8_0', sizeGB: 1.7, memGB: 2.6, ctx: 8192, caps: ['Fast', 'Extraction', 'Summaries'], tokS: 158, ttftMs: 63, loadSec: 2.1 },
  { id: 'coding', name: 'Qwen3 4B', params: '4B', base: 'Qwen3 4B', quant: 'Q4_K_M', sizeGB: 2.3, memGB: 4.0, ctx: 16384, caps: ['Code', 'Tool use', 'Charts'], tokS: 108, ttftMs: 92, loadSec: 2.0 },
  { id: 'reasoning', name: 'Qwen3 8B', params: '8B', base: 'Qwen3 8B', quant: 'Q4_K_M', sizeGB: 4.7, memGB: 6.0, ctx: 16384, caps: ['Reasoning', 'Analysis', 'Review'], tokS: 67, ttftMs: 101, loadSec: 3.5 }
]

export const modelById = (id: string): Model => MODELS.find((m) => m.id === id) ?? MODELS[0]
export const modelLabel = (id: string): string => modelById(id).name

export const CATALOG: CatalogModel[] = [
  { id: 'llama32-3b', name: 'Llama 3.2 3B Instruct', publisher: 'Meta', params: '3B', quant: 'Q4_K_M', sizeGB: 2.0, ctx: 131072, caps: ['Chat', 'Summaries'], downloads: '1.2M' },
  { id: 'phi35-mini', name: 'Phi-3.5 Mini Instruct', publisher: 'Microsoft', params: '3.8B', quant: 'Q4_K_M', sizeGB: 2.4, ctx: 131072, caps: ['Reasoning', 'Chat'], downloads: '640K' },
  { id: 'mistral-7b', name: 'Mistral 7B Instruct v0.3', publisher: 'Mistral AI', params: '7B', quant: 'Q4_K_M', sizeGB: 4.4, ctx: 32768, caps: ['Chat', 'Tool use'], downloads: '2.1M' },
  { id: 'gemma2-9b', name: 'Gemma 2 9B Instruct', publisher: 'Google', params: '9B', quant: 'Q4_K_M', sizeGB: 5.8, ctx: 8192, caps: ['Reasoning', 'Writing'], downloads: '870K' },
  { id: 'qwen25-14b', name: 'Qwen2.5 14B Instruct', publisher: 'Qwen', params: '14B', quant: 'Q4_K_M', sizeGB: 9.0, ctx: 32768, caps: ['Reasoning', 'Code', 'Analysis'], downloads: '510K' },
  { id: 'nomic-embed', name: 'nomic-embed-text v1.5', publisher: 'Nomic AI', params: '137M', quant: 'F16', sizeGB: 0.3, ctx: 8192, caps: ['Embeddings'], downloads: '3.4M' }
]

export const AGENTS: Agent[] = [
  {
    id: 'planner',
    name: 'Planner Agent',
    role: 'Planner',
    description: 'Breaks a request into a dependency graph of sub-tasks and assigns agents.',
    instructions:
      'Decompose the user request into the smallest set of verifiable steps. Prefer parallel steps when there are no data dependencies. Mark steps that write or delete files as approval checkpoints.',
    modelId: 'reasoning',
    tools: [],
    active: true,
    builtin: true
  },
  {
    id: 'data',
    name: 'Data Agent',
    role: 'Executor',
    description: 'Reads files, infers schemas and profiles datasets.',
    instructions: 'Inspect files without modifying them. Report column types, row counts, missing values and obvious anomalies.',
    modelId: 'small',
    tools: ['fs.read', 'spreadsheet'],
    active: true,
    builtin: true
  },
  {
    id: 'analysis',
    name: 'Analysis Agent',
    role: 'Executor',
    description: 'Runs statistical analysis and identifies trends.',
    instructions: 'Use Python for every numeric claim. State the method used and keep intermediate results in the shared context.',
    modelId: 'reasoning',
    tools: ['python', 'spreadsheet'],
    active: true,
    builtin: true
  },
  {
    id: 'coding',
    name: 'Coding Agent',
    role: 'Executor',
    description: 'Writes and runs code, including charts and data transforms.',
    instructions: 'Write small, testable scripts. Save charts as PNG at 2x resolution with labelled axes.',
    modelId: 'coding',
    tools: ['python', 'fs.write', 'charts'],
    active: true,
    builtin: true
  },
  {
    id: 'reviewer',
    name: 'Reviewer Agent',
    role: 'Reviewer',
    description: 'Checks outputs for correctness and consistency before delivery.',
    instructions: 'Re-derive at least two key numbers independently. Flag any claim not supported by the data.',
    modelId: 'reasoning',
    tools: ['fs.read', 'python'],
    active: true,
    builtin: true
  },
  {
    id: 'writing',
    name: 'Writing Agent',
    role: 'Executor',
    description: 'Turns findings into reports, summaries and documents.',
    instructions: 'Write for a non-technical reader. Lead with the conclusion, then evidence. Embed generated charts.',
    modelId: 'coding',
    tools: ['fs.write', 'report'],
    active: true,
    builtin: true
  }
]

export const agentById = (id: string, list: Agent[] = AGENTS): Agent | undefined => list.find((a) => a.id === id)

export const TOOLS: Tool[] = [
  { id: 'fs.read', name: 'Read files', description: 'Read files and folders inside connected workspaces.', category: 'Files', permission: 'allow', destructive: false, sandboxed: false, enabled: true },
  { id: 'fs.write', name: 'Create & edit files', description: 'Create new files and modify existing ones.', category: 'Files', permission: 'ask', destructive: false, sandboxed: false, enabled: true },
  { id: 'fs.delete', name: 'Delete files', description: 'Remove files or folders. Always destructive.', category: 'Files', permission: 'ask', destructive: true, sandboxed: false, enabled: true },
  { id: 'python', name: 'Python execution', description: 'Run Python scripts in an isolated virtual environment.', category: 'Execution', permission: 'allow', destructive: false, sandboxed: true, enabled: true },
  { id: 'shell', name: 'Terminal commands', description: 'Run shell commands in the project folder.', category: 'Execution', permission: 'ask', destructive: true, sandboxed: true, enabled: true },
  { id: 'spreadsheet', name: 'Spreadsheets & documents', description: 'Parse CSV, XLSX, DOCX and PDF files.', category: 'Analysis', permission: 'allow', destructive: false, sandboxed: false, enabled: true },
  { id: 'charts', name: 'Visualisations', description: 'Render charts to PNG or SVG.', category: 'Output', permission: 'allow', destructive: false, sandboxed: true, enabled: true },
  { id: 'report', name: 'Report generation', description: 'Assemble Markdown, HTML and PDF reports.', category: 'Output', permission: 'allow', destructive: false, sandboxed: false, enabled: true }
]

export const PROJECTS: Project[] = [
  {
    id: 'sales',
    name: 'Sales Analysis & Report',
    folder: 'C:\\Users\\me\\Documents\\Sales',
    description: 'Quarterly sales analysis, trend reports and forecasting.',
    instructions:
      'Currency is GBP. Fiscal year starts in April. Always compare against the same period last year and round percentages to one decimal place.',
    memory: [
      'Regions are North, South, East, West and Online.',
      'Q2 had a one-off bulk order of £48k from a single client — treat it as an outlier.',
      'Preferred chart style: minimal, green accent, no 3D.'
    ],
    files: [
      {
        name: 'data',
        type: 'dir',
        children: [
          { name: 'sales.csv', type: 'file', size: '2.4 MB' },
          { name: 'regions.xlsx', type: 'file', size: '84 KB' },
          { name: 'targets_2026.csv', type: 'file', size: '12 KB' }
        ]
      },
      {
        name: 'outputs',
        type: 'dir',
        children: [
          { name: 'sales_analysis.png', type: 'file', size: '128 KB', generated: true },
          { name: 'sales_report.pdf', type: 'file', size: '842 KB', generated: true },
          { name: 'trend_summary.md', type: 'file', size: '6 KB', generated: true }
        ]
      },
      { name: 'notes.md', type: 'file', size: '3 KB' }
    ],
    updated: 'Today, 10:24',
    tasks: 14
  },
  {
    id: 'thesis',
    name: 'Thesis Literature Review',
    folder: 'C:\\Users\\me\\Research\\Thesis',
    description: 'Summaries and synthesis of papers on multi-agent LLM orchestration.',
    instructions: 'Use Harvard referencing. Summaries must quote page numbers. Never invent citations.',
    memory: ['Focus area: routing and memory residency on consumer GPUs.', 'Supervisor prefers tables over prose for comparisons.'],
    files: [
      {
        name: 'papers',
        type: 'dir',
        children: [
          { name: 'routing_survey.pdf', type: 'file', size: '3.1 MB' },
          { name: 'speculative_decoding.pdf', type: 'file', size: '1.8 MB' },
          { name: 'kv_cache_offload.pdf', type: 'file', size: '2.2 MB' }
        ]
      },
      { name: 'chapter2_draft.docx', type: 'file', size: '96 KB' },
      { name: 'reading_matrix.md', type: 'file', size: '14 KB', generated: true }
    ],
    updated: 'Yesterday',
    tasks: 31
  }
]

/** Template for the demo task shown in the screenshot. */
export function salesPlan(): Step[] {
  return [
    { id: 's1', title: 'Inspect file and understand data', short: 'Read & Inspect Data', agentId: 'data', modelId: 'small', icon: 'folder', dependsOn: [], status: 'pending', progress: 0, workSec: 8, tokens: 0, tokenBudget: 4000 },
    { id: 's2', title: 'Analyse sales records and find trends', short: 'Analyse Trends', agentId: 'analysis', modelId: 'reasoning', icon: 'chart', dependsOn: ['s1'], status: 'pending', progress: 0, workSec: 26, tokens: 0, tokenBudget: 12000 },
    {
      id: 's3', title: 'Generate visualisations (charts)', short: 'Generate Visualisations', agentId: 'coding', modelId: 'coding', icon: 'code', dependsOn: ['s2'], status: 'pending', progress: 0, workSec: 14, tokens: 0, tokenBudget: 6000,
      produces: { id: 'a1', name: 'sales_analysis.png', kind: 'chart', size: '128 KB' }
    },
    { id: 's4', title: 'Verify results and consistency', short: 'Verify Results', agentId: 'reviewer', modelId: 'reasoning', icon: 'shield', dependsOn: ['s2', 's3'], status: 'pending', progress: 0, workSec: 12, tokens: 0, tokenBudget: 8000 },
    {
      id: 's5', title: 'Generate final PDF report', short: 'Generate Report', agentId: 'writing', modelId: 'coding', icon: 'file', dependsOn: ['s4'], status: 'pending', progress: 0, workSec: 12, tokens: 0, tokenBudget: 6000, approval: true,
      produces: { id: 'a2', name: 'sales_report.pdf', kind: 'pdf', size: '842 KB' }
    }
  ]
}

/** Generic plan used for new autonomous tasks typed into the composer. */
export function genericPlan(prompt: string): Step[] {
  const lower = prompt.toLowerCase()
  const wantsCode = /code|script|python|chart|plot|visual/.test(lower)
  const wantsDoc = /report|pdf|document|write|summary|summar/.test(lower)
  const steps: Step[] = [
    { id: 'g1', title: 'Understand the request and gather context', short: 'Gather Context', agentId: 'data', modelId: 'small', icon: 'search', dependsOn: [], status: 'pending', progress: 0, workSec: 6, tokens: 0, tokenBudget: 3000 },
    { id: 'g2', title: 'Reason about the approach', short: 'Plan Approach', agentId: 'analysis', modelId: 'reasoning', icon: 'brain', dependsOn: ['g1'], status: 'pending', progress: 0, workSec: 14, tokens: 0, tokenBudget: 9000 }
  ]
  if (wantsCode)
    steps.push({ id: 'g3', title: 'Write and run code', short: 'Write Code', agentId: 'coding', modelId: 'coding', icon: 'code', dependsOn: ['g2'], status: 'pending', progress: 0, workSec: 12, tokens: 0, tokenBudget: 6000, produces: { id: 'ga1', name: 'output_chart.png', kind: 'chart', size: '96 KB' } })
  steps.push({ id: 'g4', title: 'Review the result', short: 'Review', agentId: 'reviewer', modelId: 'reasoning', icon: 'shield', dependsOn: [steps[steps.length - 1].id], status: 'pending', progress: 0, workSec: 8, tokens: 0, tokenBudget: 6000 })
  steps.push({
    id: 'g5', title: wantsDoc ? 'Write the final document' : 'Summarise the outcome', short: wantsDoc ? 'Write Document' : 'Summarise', agentId: 'writing', modelId: 'coding', icon: 'pen', dependsOn: ['g4'], status: 'pending', progress: 0, workSec: 8, tokens: 0, tokenBudget: 4000, approval: wantsDoc,
    produces: wantsDoc ? { id: 'ga2', name: 'document.md', kind: 'md', size: '14 KB' } : undefined
  })
  return steps
}

export const HISTORY: HistoryItem[] = [
  {
    id: 'h1', title: 'Sales Analysis & Report', kind: 'task', project: 'Sales Analysis & Report', date: 'Today, 10:24', duration: '1m 12s', status: 'done', agents: ['Data', 'Analysis', 'Coding', 'Reviewer', 'Writing'], models: ['small', 'reasoning', 'coding'], steps: 5, tokens: 31840,
    log: [
      { time: '10:24:02', level: 'info', msg: 'Planner produced 5 steps (2 models, 5 agents)' },
      { time: '10:24:10', level: 'ok', msg: 'Read & Inspect Data completed in 8s' },
      { time: '10:24:11', level: 'route', msg: 'Qwen3 8B selected for trend analysis (needs multi-step reasoning)' },
      { time: '10:24:44', level: 'tool', msg: 'python: groupby(region, month) → 60 rows' },
      { time: '10:25:14', level: 'ok', msg: 'Report written to outputs/sales_report.pdf' }
    ]
  },
  {
    id: 'h2', title: 'Summarise Q3 board meeting notes', kind: 'chat', project: '—', date: 'Today, 09:02', duration: '18s', status: 'done', agents: ['Writing'], models: ['small'], steps: 1, tokens: 2210,
    log: [{ time: '09:02:11', level: 'route', msg: 'Qwen3 1.7B selected (short summarisation, low complexity)' }]
  },
  {
    id: 'h3', title: 'Build reading matrix from 12 papers', kind: 'task', project: 'Thesis Literature Review', date: 'Yesterday, 16:40', duration: '6m 03s', status: 'done', agents: ['Planner', 'Data', 'Writing', 'Reviewer'], models: ['small', 'reasoning', 'coding'], steps: 7, tokens: 88120,
    log: [
      { time: '16:40:03', level: 'info', msg: 'Planner produced 7 steps with 3 parallel branches' },
      { time: '16:43:51', level: 'warn', msg: 'Context budget 92% on step 4 — older turns compressed' },
      { time: '16:46:06', level: 'ok', msg: 'reading_matrix.md written' }
    ]
  },
  {
    id: 'h4', title: 'Refactor plotting script', kind: 'task', project: 'Sales Analysis & Report', date: 'Yesterday, 11:15', duration: '2m 41s', status: 'stopped', agents: ['Coding', 'Reviewer'], models: ['coding', 'reasoning'], steps: 3, tokens: 14400,
    log: [
      { time: '11:15:22', level: 'tool', msg: 'python: pytest -q → 2 failed' },
      { time: '11:17:03', level: 'warn', msg: 'Run stopped by user' }
    ]
  },
  {
    id: 'h6', title: 'Clean up duplicate rows in regions.xlsx', kind: 'task', project: 'Sales Analysis & Report', date: '26 Nov, 14:03', duration: '35s', status: 'failed', agents: ['Data'], models: ['small'], steps: 2, tokens: 3120,
    log: [
      { time: '14:03:30', level: 'warn', msg: 'Write to regions.xlsx requires approval' },
      { time: '14:03:37', level: 'error', msg: 'Approval denied — no changes made' }
    ]
  },
  {
    id: 'h7', title: 'Explain KV-cache offloading', kind: 'chat', project: 'Thesis Literature Review', date: '25 Nov, 09:48', duration: '41s', status: 'done', agents: ['Analysis'], models: ['reasoning'], steps: 1, tokens: 4820,
    log: [{ time: '09:48:02', level: 'route', msg: 'Qwen3 8B selected (conceptual explanation)' }]
  }
]

/** Monthly sales used by the chart preview. */
export const MONTHLY_SALES = [
  { m: 'Apr', v: 182 },
  { m: 'May', v: 196 },
  { m: 'Jun', v: 241 },
  { m: 'Jul', v: 228 },
  { m: 'Aug', v: 219 },
  { m: 'Sep', v: 254 },
  { m: 'Oct', v: 271 },
  { m: 'Nov', v: 298 }
]
