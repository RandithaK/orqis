import { CalendarClock, Plug } from 'lucide-react'
import { Badge, Card, Page, PageHeader } from '@/components/ui'
import { useApp } from '@/store/app'

const CONTENT = {
  automations: {
    icon: CalendarClock,
    title: 'Automations',
    subtitle: 'Scheduled tasks and reusable workflows.',
    items: ['Run a saved workflow every morning', 'Watch a folder and process new files', 'Prepare a weekly summary of your project']
  },
  integrations: {
    icon: Plug,
    title: 'Integrations',
    subtitle: 'MCP servers, external applications and plugins.',
    items: ['Connect local MCP servers as agent tools', 'Open outputs directly in Excel, VS Code or Obsidian', 'Install community plugins for new file types']
  }
}

export function ComingSoonPage(): JSX.Element {
  const page = useApp((s) => s.page)
  const c = CONTENT[page === 'integrations' ? 'integrations' : 'automations']
  return (
    <Page className="max-w-[760px]">
      <PageHeader title={c.title} subtitle={c.subtitle} actions={<Badge tone="gray">Phase 3</Badge>} />
      <Card className="p-8 text-center">
        <span className="mx-auto flex h-12 w-12 items-center justify-center rounded-2xl bg-brand-soft text-brand-ink">
          <c.icon className="h-6 w-6" />
        </span>
        <h2 className="mt-4 text-[17px] font-semibold">Coming in a later release</h2>
        <ul className="mx-auto mt-4 max-w-[420px] space-y-2 text-left text-[13px] text-muted">
          {c.items.map((i) => (
            <li key={i} className="flex gap-2">
              <span className="mt-[7px] h-1.5 w-1.5 shrink-0 rounded-full bg-brand" />
              {i}
            </li>
          ))}
        </ul>
      </Card>
    </Page>
  )
}
