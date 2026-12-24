import type {SessionControlState} from '../shared/api';
import type {SessionLaunchChoices} from '../../sessions/shared/api';

export type ModelBrand = 'anthropic' | 'openai' | 'google' | 'mistral';

interface ParsedModelId {
  provider: string | null;
  modelPath: string;
  upstreamVendor: string | null;
  leafId: string;
}

interface ModelIdentity {
  brand: ModelBrand | null;
  provider: string | null;
  providerLabel: string | undefined;
}

export interface ModelPickerOptionPlan {
  value: string;
  displayLabel: string;
  description: string | undefined;
  brand: ModelBrand | null;
  searchLabel: string;
  isAction?: boolean;
}

export function filterModels(models: readonly ModelPickerOptionPlan[], query: string) {
  const term = query.trim().toLowerCase();
  const filteredModels = term
    ? models.filter(item => item.isAction || item.searchLabel.toLowerCase().includes(term))
    : models;
  return {filteredModels, noMatches: Boolean(term) && !filteredModels.some(item => !item.isAction)};
}

const UPSTREAM_VENDORS = new Map<string, ModelBrand>([
  ['anthropic', 'anthropic'], ['claude', 'anthropic'], ['openai', 'openai'],
  ['google', 'google'], ['gemini', 'google'], ['mistral', 'mistral'], ['mistralai', 'mistral'],
]);

const FIRST_PARTY_PROVIDERS = new Map<string, ModelBrand>([
  ...UPSTREAM_VENDORS,
  ['claude-code', 'anthropic'], ['openai-codex', 'openai'], ['codex', 'openai'],
  ['azure-openai', 'openai'], ['azure-openai-responses', 'openai'],
  ['google-ai', 'google'], ['google-gemini', 'google'], ['google-gemini-cli', 'google'], ['gemini-cli', 'google'],
]);

const PROVIDER_LABELS = new Map([
  'Anthropic', 'Claude', 'OpenAI', 'Google', 'Gemini', 'Mistral', 'Claude Code', 'OpenAI Codex',
  'Azure OpenAI', 'Codex', 'Google AI', 'Google Gemini', 'Gemini CLI', 'Google Vertex', 'Google Antigravity',
  'OpenRouter', 'Amazon Bedrock', 'AWS Bedrock', 'Bedrock', 'Vertex AI', 'GitHub Copilot', 'xAI', 'DeepSeek',
  'Groq', 'Together', 'Together AI', 'Fireworks', 'Fireworks AI', 'Perplexity', 'Cerebras', 'Cohere',
  'Ollama', 'LM Studio', 'LiteLLM', 'OpenCode', 'Antigravity', 'Vercel', 'Azure',
].map(label => [label.toLowerCase().replaceAll(' ', '-'), label]));
const PROVIDER_ALIASES = new Map([
  ['mistralai', 'Mistral'], ['azure-openai-responses', 'Azure OpenAI'], ['google-gemini-cli', 'Google Gemini'],
  ['vertex', 'Vertex AI'], ['vertexai', 'Vertex AI'], ['x-ai', 'xAI'], ['togetherai', 'Together AI'],
  ['lmstudio', 'LM Studio'], ['huggingface', 'Hugging Face'],
]);

const CLAUDE_FAMILY = /^claude(?:$|[-._:\s/])/;
const OPENAI_FAMILY = /^(?:gpt|chatgpt|o[134]|codex)(?:$|[-._:\s/])/;
const GOOGLE_FAMILY = /^gemini(?:$|[-._:\s/])/;
const MISTRAL_FAMILY = /^(?:mistral|mixtral|codestral|devstral|ministral|magistral|pixtral)(?:$|[-._:\s/])/;
const CLAUDE_CODE_BARE_ALIASES = /^(?:default|sonnet|opus|haiku|opusplan)(?:$|\[|[-._:\s])/;
const DOTTED_VENDOR_PREFIX = /^(?:[a-z]+(?:-[a-z]+)?\.)?(anthropic|openai|google|mistral)\./;

export function parseModelId(id: string): ParsedModelId {
  const slash = id.indexOf('/');
  if (slash > 0 && slash < id.length - 1) {
    const provider = id.slice(0, slash);
    const modelPath = id.slice(slash + 1);
    const innerSlash = modelPath.indexOf('/');
    const upstreamVendor = innerSlash > 0 && innerSlash < modelPath.length - 1 ? modelPath.slice(0, innerSlash) : null;
    const leafId = modelPath.slice(modelPath.lastIndexOf('/') + 1);
    return {provider, modelPath, upstreamVendor, leafId};
  }
  return {provider: null, modelPath: id, upstreamVendor: null, leafId: id};
}

export function humanizeProvider(provider: string): string {
  const key = provider.toLowerCase();
  return PROVIDER_LABELS.get(key) ?? PROVIDER_ALIASES.get(key) ?? provider;
}

function modelBrand({provider, modelPath, upstreamVendor, leafId}: ParsedModelId, harness?: string | null): ModelBrand | null {
  if (provider !== null) {
    const brand = FIRST_PARTY_PROVIDERS.get(provider.toLowerCase());
    if (brand) return brand;

    const vendor = upstreamVendor?.toLowerCase() ?? modelPath.toLowerCase().match(DOTTED_VENDOR_PREFIX)?.[1];
    if (vendor) return UPSTREAM_VENDORS.get(vendor) ?? null;
  }

  const normalized = leafId.toLowerCase();
  if (CLAUDE_FAMILY.test(normalized)) return 'anthropic';
  if (OPENAI_FAMILY.test(normalized)) return 'openai';
  if (GOOGLE_FAMILY.test(normalized)) return 'google';
  if (MISTRAL_FAMILY.test(normalized)) return 'mistral';
  if (!provider && harness === 'claude-code' && CLAUDE_CODE_BARE_ALIASES.test(normalized)) return 'anthropic';
  return null;
}

export function resolveModelBrand(id: string, harness?: string | null): ModelBrand | null {
  return modelBrand(parseModelId(id.trim()), harness);
}

export function resolveModelIdentity(id: string, harness?: string | null): ModelIdentity {
  const parsed = parseModelId(id.trim());
  const brand = modelBrand(parsed, harness);
  const source = parsed.provider ?? brand;
  return {brand, provider: parsed.provider, providerLabel: source ? humanizeProvider(source) : undefined};
}

type NamedModels = readonly Pick<SessionControlState['models'][number], 'id' | 'name'>[];

function modelDisplayName(id: string, models: NamedModels): string {
  const name = models.find(model => model.id === id)?.name;
  if (name && name !== id) return name;
  return (id.slice(id.lastIndexOf('/') + 1) || id).replace(/[-_]+/g, ' ')
    .replace(/^gpt\s+(?=\d)/i, 'GPT-').replace(/^gpt\b/i, 'GPT').replace(/\b[a-z]/g, letter => letter.toUpperCase());
}

export function rolePreset(state: Pick<SessionControlState, 'roleModels'>, role: string) {
  return Object.hasOwn(state.roleModels, role) ? state.roleModels[role] : undefined;
}

export function buildModelControlPlan({
  state,
  draft,
  isDraft,
  needsModel,
  hasReset,
  emptyChoice,
  resetChoice,
}: {
  state: Pick<SessionControlState, 'harness' | 'model' | 'role' | 'roleModels' | 'bound' | 'modelUnavailable'> & {models: NamedModels};
  draft: SessionLaunchChoices | undefined;
  isDraft: boolean;
  needsModel: boolean;
  hasReset: boolean;
  emptyChoice: string;
  resetChoice: string;
}) {
  const model = isDraft ? draft?.model : state.model;
  const role = isDraft ? draft?.role : state.role;
  const roleModel = isDraft && role ? rolePreset(state, role)?.model ?? null : null;
  const effectiveModel = model ?? (role ? roleModel : state.model);
  const active = effectiveModel ? resolveModelIdentity(effectiveModel, state.harness) : undefined;

  function option(value: string, displayLabel = value, modelId: string | null = value): ModelPickerOptionPlan {
    const identity = modelId === effectiveModel ? active : modelId ? resolveModelIdentity(modelId, state.harness) : undefined;
    const searchTerms = new Set([displayLabel, modelId, identity?.providerLabel].filter(Boolean));
    return {
      value,
      displayLabel,
      description: identity?.providerLabel,
      brand: identity?.brand ?? null,
      searchLabel: [...searchTerms].join('\n'),
    };
  }

  const options = state.models.map(({id, name}) => option(id, name || id));
  if (model && !options.some(item => item.value === model)) options.unshift(option(model));
  const hasModels = options.length > 0;

  const inheritedModel = state.model && isDraft && !role
    ? options.find(option => option.value === state.model)?.displayLabel ?? state.model
    : undefined;
  const modelDefault = inheritedModel
    ? `Harness default (${inheritedModel})`
    : isDraft && role ? `From role ${role}${roleModel ? ` (${modelDisplayName(roleModel, state.models)})` : ''}` : 'Harness default';

  if (isDraft || !model) {
    const inherited = option(emptyChoice, modelDefault, inheritedModel ? state.model : null);
    options.unshift({...inherited, description: undefined});
  }

  const manualModel = Boolean(state.modelUnavailable && !state.bound);
  if (hasReset && !manualModel) {
    options.push({...option(resetChoice, 'Undo change', null), isAction: true});
  }

  const displayLabels = new Map(options.map(option => [option.value, option.displayLabel]));
  const manualLabel = effectiveModel
    ? modelDisplayName(effectiveModel, state.models)
    : needsModel ? 'Choose model' : modelDefault;

  return {
    effectiveModel,
    activeBrand: active?.brand ?? null,
    providerLabel: active?.providerLabel,
    inheritedModel,
    modelDefault,
    manualLabel,
    manualModel,
    hasModels,
    hasSearch: options.length > 8,
    options,
    displayLabels,
  };
}
