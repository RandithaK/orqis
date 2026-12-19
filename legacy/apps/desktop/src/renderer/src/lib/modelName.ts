import { MODELS } from '@/data/mock'
import { useModels } from '@/store/models'

/**
 * Display name for a model id: the engine's model list when connected, the sample models in demo mode.
 * Unknown ids are shown as-is rather than guessed.
 */
export function useModelLabel(): (id: string | null | undefined) => string {
  const models = useModels((s) => s.models)
  return (id) => {
    if (!id) return ''
    return models.find((m) => m.id === id)?.name ?? (models.length ? id : MODELS.find((m) => m.id === id)?.name ?? id)
  }
}
