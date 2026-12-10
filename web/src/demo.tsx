import { useQuery } from '@tanstack/react-query'
import { api } from '@kubuno/sdk'
import { FlaskConical } from 'lucide-react'

/**
 * Demo mode, as reported by the books server (`GET /books/settings`). The server
 * is the source of truth: the core hands it `KUBUNO_DEMO_MODE` when the whole
 * instance is a public demo. In the demo no online metadata is searched and no
 * cover is downloaded from a URL.
 */
export function useBooksDemo(): boolean {
  const { data } = useQuery({
    queryKey: ['books-module-info'],
    queryFn: () => api.get<{ demo?: boolean }>('/books/settings').then(r => r.data),
    staleTime: Infinity,
  })
  return data?.demo === true
}

/** Short explanation shown where an external lookup would normally be offered. */
export function DemoNotice({ children }: { children?: React.ReactNode }) {
  return (
    <div className="mb-3 flex items-start gap-2 rounded-lg border border-primary/30 bg-primary/5 px-3 py-2 text-sm text-text-secondary">
      <FlaskConical size={16} className="mt-0.5 flex-shrink-0 text-primary" />
      <p className="text-xs leading-relaxed">
        {children ?? 'Demo: online metadata search and cover download are disabled.'}
      </p>
    </div>
  )
}
