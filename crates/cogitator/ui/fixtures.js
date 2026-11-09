export const FIXTURE_GATE = {
  enabled: true,
  open_for_background: false,
  open_for_interactive: true,
  reasons: ['Other programs are using video memory.'],
  idle_secs_needed: 300,
  vram_headroom_mb: 2000,
  sample: { idle_secs: 600, games: [], vram_total_mb: 16000, vram_free_mb: 2000, vram_cogitator_mb: 4000, ram_free_mb: 32000 },
  vram_holders: [{ name: 'Game.exe', mb: 8500 }, { name: 'Browser.exe', mb: 1500 }],
  loaded: [
    { id: 'fixture-chat', memory_mb: 4000, in_flight: 1, unloads_in_secs: 240 },
    { id: 'fixture-picture', memory_mb: 2000, in_flight: 0, unloads_in_secs: 120 },
  ],
  pressure: { active: true, over_budget: true, shedding_enabled: true, external_mb: 10000, budget_mb: 4000, loaded_mb: 6000, shedding: ['fixture-chat'], draining: ['fixture-chat'], since_secs: 42 },
};

export const FIXTURE_PRESSURE_HOSTS = {
  self: {
    name: 'fixture-node',
    ledger: {
      total_mb: 16000, budget_mb: 15000, used_mb: 6000, free_mb: 9000,
      models: FIXTURE_GATE.loaded.map((m, i) => ({ ...m, state: m.in_flight ? 'busy' : 'ready', priority: i, idle_secs: 60, idle_ttl_secs: 300 })),
    },
  },
  peers: [],
};

export const MEDIA_T = {
  taskLead: 'Choose a task to find a model for it.',
  tabsLabel: 'Media pages',
  tasksTab: 'Tasks',
  installedTab: 'Installed',
  familiesTab: 'Families',
  browseTab: 'Browse all',
  browseOnly: 'browse only',
  curated: 'Our pick',
  showPicks: 'Show picks',
  trendingHeadline: 'Trending, no pick yet',
  nothingLoaded: 'Nothing loaded yet',
  retry: 'Retry',
  tasksLoading: 'Loading tasks...',
  taskMissing: 'This task is not in the list. Go back to tasks to choose another.',
  backTasks: 'Back to tasks',
  pickTitle: 'Pick',
  researching: 'This task has no pick yet. Picks are researched and chosen for each task, and this one is still in progress.',
  picksUnavailable: 'Could not load the picks for this task. Try again in a moment.',
  machineNote: 'On this machine',
  licenseNote: 'License',
  alternatives: 'Alternatives',
  newest: 'Newest contenders',
  windows: { now: 'Trending now', rising: 'Rising this month', new: 'New releases' },
  weekRank: (n) => `No. ${n} this week`,
  monthRank: (n) => `No. ${n} this month`,
  alsoOn: (name) => `Also on ${name}`,
  windowUnavailable: 'This list could not be loaded. Try again in a moment.',
  noItems: 'No models in this list yet.',
  sources: { hf: 'Hugging Face', civitai: 'Civitai' },
  sourceToken: 'Civitai lists work better with a token',
  sourceError: (name) => `${name} could not be loaded. Try again later.`,
  taskKinds: { base: 'base', finetune: 'fine-tune', lora: 'LoRA', other: 'other' },
  taskCols: { model: 'Model and maker', source: 'Source', kind: 'Kind', downloads: 'Total downloads', size: 'Download size', likes: 'Likes', age: 'Age', action: 'Action' },
  unknown: 'unknown',
  sizeUnknown: '-',
  sizedFor: (name) => `Checked against ${name}`,
  buildLine: (name, n) => n > 1 ? `${name} (${n} sizes)` : name,
  fitPhrases: { gpu: 'Fits graphics card', split: 'Shares main memory', cpu: 'Main memory only', no: "Won't fit", unknown: 'Fit not known' },
  ageDays: (n) => `${n} ${n === 1 ? 'day' : 'days'} old`,
  useTaskModel: 'Use model',
  getTaskModel: 'Get model',
  nextJob: 'Saved as the model for your next job.',
  choiceFailed: 'Could not save your model choice because browser storage is blocked. Allow storage for this site and try again.',
  fixtureNote: 'Showing sample data for development. Live results need the task routes.',
  familiesEmpty: 'No installed model families found yet.',
  familyCols: { family: 'Family', model: 'Installed model', parts: 'Parts' },
  familyUnknown: 'Unknown family',
  partsReady: 'Parts found',
  partsMissing: 'Parts missing',
  partsUnknown: 'Parts not known yet',
  taskNotInstalled: 'This model is not installed on this machine. Its source page has more about it.',
  taskCopy: {
    'make-picture': ['Make a picture', 'Write a description and get back a matching image.'],
    'edit-picture': ['Edit a picture', 'Start from a picture you already have and change it with words or a second image.'],
    'make-video': ['Make a video', 'Describe what should happen on screen to create a video.'],
    'animate-picture': ['Animate a picture', 'Bring a still image to life as a moving scene.'],
    'change-video': ['Change a video', 'Restyle footage you already have so it takes on a different look.'],
    'speak-text': ['Speak text', 'Paste in some text and hear it read aloud.'],
    'transcribe-speech': ['Transcribe speech', 'Get a written transcript of what is said in a recording.'],
    'make-sound': ['Make music and sounds', 'You can describe music or a sound in plain words and get it as audio.'],
    'clean-audio': ['Clean up audio', 'Clear up a noisy recording or give it a different sound.'],
    'make-3d': ['Make a 3D model', 'Turn a description or an image into a 3D model.'],
  },
  fixtureWhy: 'A compact starting point for trying picture generation.',
  fixtureMachine: 'Check that the required encoder and VAE are installed before the next job.',
  fixtureLicense: 'The source lists Apache 2.0. Read the source license before use.',
  fixtureAlternative: 'A quantized alternative when memory is limited.',
  fixtureNewest: 'A newer specialist to compare with the base model.',
  fixtureNewName: 'New picture',
  fixtureTooBigName: 'Oversized test picture',
  fixtureFitUnknownName: 'Unsized test picture',
  fixtureModelName: (n) => `Fixture art model ${n}`,
  fixtureMakerName: (n) => `fixture-maker-${n}`,
  fixtureDescription: 'A sample model for searching by description and tags.',
};

const TASK_MAPPINGS = [
  ['make-picture', ['text'], 'image', ['text-to-image'], ['Checkpoint'], true],
  ['edit-picture', ['image', 'text'], 'image', ['image-to-image'], [], true],
  ['make-video', ['text'], 'video', ['text-to-video'], [], false],
  ['animate-picture', ['image'], 'video', ['image-to-video'], [], false],
  ['change-video', ['video'], 'video', ['video-to-video'], [], false],
  ['speak-text', ['text'], 'audio', ['text-to-speech'], [], false],
  ['transcribe-speech', ['audio'], 'text', ['automatic-speech-recognition'], [], false],
  ['make-sound', ['text'], 'audio', ['text-to-audio'], [], false],
  ['clean-audio', ['audio'], 'audio', ['audio-to-audio'], [], false],
  ['make-3d', ['text', 'image'], '3D', ['text-to-3d', 'image-to-3d'], [], false],
];
const FIXTURE_TIME = 1792195200;
export const FIXTURE_TASKS = {
  tasks: TASK_MAPPINGS.map(([id, input, output, hf_pipeline_tags, civitai_types, runnable]) => ({ id, label: MEDIA_T.taskCopy[id][0], blurb: MEDIA_T.taskCopy[id][1], input, output, hf_pipeline_tags, civitai_types, runnable })),
  fetched_at: FIXTURE_TIME,
};
const TASK_ITEMS = [
  { id: 'hf:black-forest-labs/FLUX.2-klein-4B', source: 'hf', name: 'FLUX.2 Klein 4B', maker: 'black-forest-labs', url: 'https://huggingface.co/black-forest-labs/FLUX.2-klein-4B', kind: 'base', downloads: 203871, likes: 912, age_days: 45, week_rank: 1, month_rank: 2, thumbnail: null, size: { bytes: 7800000000, build: 'bf16', fit: 'gpu', builds: 4 }, also: [{ source: 'civitai', id: 'civitai:5678', size_bytes: 6200000000, url: 'https://civitai.com/models/5678', downloads: 96000, likes: 340, age_days: 45, week_rank: 3, month_rank: 15 }] },
  { id: 'civitai:1234', source: 'civitai', name: 'Picture study', maker: 'cabinet-fixture', url: 'https://civitai.com/models/1234', kind: 'other', downloads: null, likes: null, age_days: 3, week_rank: 2, month_rank: null, thumbnail: null, size: { bytes: 12000000000, build: 'fp16 pruned', fit: 'split', builds: 1 }, also: [] },
  { id: 'hf:xocialize/consistence-edit-FLUX.2-klein-4B-lora', source: 'hf', name: 'Consistence Edit LoRA', maker: 'xocialize', url: 'https://huggingface.co/xocialize/consistence-edit-FLUX.2-klein-4B-lora', kind: 'lora', downloads: 1800, likes: 29, age_days: 1, week_rank: 4, month_rank: 8, thumbnail: null, size: { bytes: 300000000, build: 'default', fit: 'cpu', builds: 1 }, also: [] },
  { id: 'hf:cabinet-fixture/new-picture', source: 'hf', name: MEDIA_T.fixtureNewName, maker: 'cabinet-fixture', url: 'https://huggingface.co/cabinet-fixture/new-picture', kind: 'other', downloads: null, likes: null, age_days: 0, week_rank: null, month_rank: null, thumbnail: null, size: null, also: [] },
];
TASK_ITEMS.push(
  { ...TASK_ITEMS[3], id: 'hf:cabinet-fixture/large-picture', name: MEDIA_T.fixtureTooBigName, age_days: 4, week_rank: 5, size: { bytes: 120000000000, build: 'fp32', fit: 'no', builds: 1 } },
  { ...TASK_ITEMS[3], id: 'hf:cabinet-fixture/unmeasured-picture', name: MEDIA_T.fixtureFitUnknownName, age_days: 4, week_rank: 6, size: { bytes: 2000000000, build: 'fp8', fit: 'unknown', builds: 1 } },
);
for (let i = 1; i <= 30; i++) {
  const source = i % 2 ? 'hf' : 'civitai';
  const id = source === 'hf' ? `hf:fixture/model-${i}` : `civitai:${8000 + i}`;
  const alternate = source === 'hf' ? 'civitai' : 'hf';
  const otherId = alternate === 'hf' ? `hf:fixture/model-${i}` : `civitai:${8000 + i}`;
  TASK_ITEMS.push({
    id, source, name: MEDIA_T.fixtureModelName(i), maker: MEDIA_T.fixtureMakerName(i),
    url: source === 'hf' ? `https://huggingface.co/fixture/model-${i}` : `https://civitai.com/models/${8000 + i}`,
    kind: ['base', 'finetune', 'lora', 'other'][i % 4], downloads: 50000 - i * 731, likes: 900 - i * 11,
    age_days: i * 7, week_rank: i, month_rank: i + 2, thumbnail: null,
    size: { bytes: [1200000000, 5200000000, 8800000000][i % 3], build: ['fp8', 'Q5_K_M', 'bf16'][i % 3], fit: ['gpu', 'split', 'cpu', 'no', 'unknown'][i % 5], builds: 1 },
    tags: i % 3 ? ['anime', 'portrait'] : ['pixel art'], description: MEDIA_T.fixtureDescription,
    base_model: 'FLUX.2-klein-4B', license: i % 2 ? 'apache-2.0' : null,
    also: i % 4 === 0 ? [{ source: alternate, id: otherId, name: MEDIA_T.fixtureModelName(i), url: alternate === 'hf' ? `https://huggingface.co/fixture/model-${i}` : `https://civitai.com/models/${8000 + i}`, downloads: 1200 + i, likes: 20 + i, age_days: i * 7 }] : [],
  });
}
const FIXTURE_SIZE_HOST = { name: 'fixture-host', budget_mb: 12000 };
export const FIXTURE_SIZES = {
  host: FIXTURE_SIZE_HOST, fetched_at: FIXTURE_TIME,
  sizes: { ...Object.fromEntries(TASK_ITEMS.map((item) => [item.id, item.size])), 'hf:unsloth/FLUX.2-klein-4B-GGUF': { bytes: 5300000000, build: 'Q8_0', fit: 'gpu', builds: 4 } },
};
export const FIXTURE_TRENDING = Object.fromEntries(['make-picture', 'edit-picture'].map((task) => [task,
  Object.fromEntries(Object.keys(MEDIA_T.windows).map((window) => [window, {
    task, window, items: (window === 'rising' ? TASK_ITEMS.slice(0, 30).filter((item) => (item.age_days ?? 0) > 30 && item.downloads > 0) : window === 'new' ? TASK_ITEMS.slice(0, 30).filter((item) => (item.age_days ?? 0) <= 30) : TASK_ITEMS.slice(0, 30)).filter((item) => task === 'make-picture' || item.source === 'hf').map((item, index) => task === 'make-picture' ? { ...item, age_days: window === 'new' ? Math.min(item.age_days ?? 0, 30) : window === 'rising' ? Math.max(item.age_days ?? 0, 31) : item.age_days, week_rank: item.week_rank ?? index + 1, month_rank: item.month_rank ?? index + 1 } : { ...item, also: [], week_rank: item.week_rank ?? index + 1, month_rank: item.month_rank ?? index + 1 }),
    host: FIXTURE_SIZE_HOST, fetched_at: FIXTURE_TIME, sources: { huggingface: 'ok', civitai: task === 'make-picture' ? 'no-token' : 'off' },
  }])),
]));
const CATALOG_ITEMS = [...TASK_ITEMS.slice(0, 30)];
for (let i = 31; i <= 185; i++) {
  const source = i % 2 ? 'hf' : 'civitai';
  const id = source === 'hf' ? `hf:catalog/model-${i}` : `civitai:${9000 + i}`;
  CATALOG_ITEMS.push({
    id, source, name: MEDIA_T.fixtureModelName(i), maker: MEDIA_T.fixtureMakerName(i),
    url: source === 'hf' ? `https://huggingface.co/catalog/model-${i}` : `https://civitai.com/models/${9000 + i}`,
    kind: i % 3 ? 'base' : 'lora', downloads: i % 17 ? 120000 - i * 513 : 2, likes: i % 17 ? 1500 - i * 7 : 1,
    age_days: i * 3, week_rank: null, month_rank: null, thumbnail: null, size: null,
    tags: ['picture'], description: MEDIA_T.fixtureDescription, also: i % 5 === 0 ? [{ source: source === 'hf' ? 'civitai' : 'hf', id: source === 'hf' ? `civitai:${9000 + i}` : `hf:catalog/model-${i}`, url: source === 'hf' ? `https://civitai.com/models/${9000 + i}` : `https://huggingface.co/catalog/model-${i}`, downloads: 1200 + i, likes: 20 + i, age_days: i * 3 }] : [],
  });
}
for (let i = 1; i <= 3; i++) CATALOG_ITEMS.push({
  ...TASK_ITEMS[0], id: `hf:catalog/quant-${i}`, name: MEDIA_T.fixtureModelName(185 + i),
  url: `https://huggingface.co/catalog/quant-${i}`, also: [], quantized_base: TASK_ITEMS[0].id,
});
for (const [index, item] of CATALOG_ITEMS.entries()) FIXTURE_SIZES.sizes[item.id] = item.size || (index % 4 ? { bytes: index % 9 ? 4000000000 : 120000000000, build: 'fp16', fit: index % 9 ? 'gpu' : 'no', builds: 1 } : null);
export const FIXTURE_SEARCH = Object.fromEntries(TASK_MAPPINGS.map(([task]) => [task,
  (query = '', options = {}) => {
    const words = query.toLocaleLowerCase().match(/[\p{L}\p{N}]+/gu) || [];
    let items = CATALOG_ITEMS.filter((item) => words.every((word) => `${item.name} ${item.maker}`.toLocaleLowerCase().includes(word))).map((item) => ({ ...item, size: null, also: [...(item.also || [])], folded: [] }));
    if (options.fold !== false) {
      const parents = new Map(items.map((item) => [item.id, item]));
      items = items.filter((item) => {
        const parent = parents.get(item.quantized_base);
        if (!parent) return true;
        parent.folded.push({ id: item.id, name: item.name, downloads: item.downloads, likes: item.likes, relation: 'quantized' });
        return false;
      });
    }
    const hidden = options.floors === false ? 0 : items.filter((item) => (item.downloads || 0) < 50 && (item.likes || 0) < 5).length;
    if (options.floors !== false) items = items.filter((item) => (item.downloads || 0) >= 50 || (item.likes || 0) >= 5);
    const score = (item) => Math.log1p(item.downloads || 0) + 1.2 * Math.log1p(item.likes || 0) + 2 * Math.exp(-(item.age_days ?? 731) / 180) - ((item.age_days ?? 731) > 730 ? 1.5 : 0);
    const descending = (a, b, key) => a[key] == null || b[key] == null ? a[key] == null ? b[key] == null ? 0 : 1 : -1 : b[key] - a[key];
    items.sort((a, b) => (options.sort === 'downloads' ? descending(a, b, 'downloads') : options.sort === 'likes' ? descending(a, b, 'likes') : options.sort === 'new' ? (a.age_days ?? Infinity) - (b.age_days ?? Infinity) : score(b) - score(a) || descending(a, b, 'downloads')) || a.id.localeCompare(b.id));
    const offset = Number(options.cursor?.replace(/^fixture_/, '') || 0), limit = Math.max(1, Math.min(50, options.limit || 50)), end = offset + limit;
    return { task, window: 'all', items: items.slice(offset, end), next_cursor: end < items.length ? `fixture_${end}` : null, hidden: { floors: hidden }, host: FIXTURE_SIZE_HOST, fetched_at: FIXTURE_TIME, sources: { huggingface: 'ok', civitai: task === 'make-picture' ? 'ok' : 'off' } };
  },
]));
export const FIXTURE_PICKS = {
  version: 1, updated: FIXTURE_TIME,
  tasks: { 'make-picture': {
    pick: { id: TASK_ITEMS[0].id, why: MEDIA_T.fixtureWhy, machine_note: MEDIA_T.fixtureMachine },
    alternatives: [{ id: 'hf:unsloth/FLUX.2-klein-4B-GGUF', why: MEDIA_T.fixtureAlternative }],
    newest: [{ id: TASK_ITEMS[2].id, why: MEDIA_T.fixtureNewest }],
    license_note: MEDIA_T.fixtureLicense,
  } },
};

// Development fixture for the model page: real Hugging Face variant data for FLUX.2 klein 4B (2026-10-17).
// Sizes of GGUF tiers are estimates. Used only with ?fixture=1 or when the variants route is not available yet.
export const FIXTURE_VARIANTS = {
 "base": "black-forest-labs/FLUX.2-klein-4B",
 "variants": [
  {
   "id": "hf:black-forest-labs/FLUX.2-klein-4B",
   "source": "huggingface",
   "url": "https://huggingface.co/black-forest-labs/FLUX.2-klein-4B",
   "name": "FLUX.2-klein-4B",
   "maker": "black-forest-labs",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "official",
   "kind": "checkpoint",
   "formats": [
    "bf16"
   ],
   "quant_tiers": [
    {
     "name": "bf16",
     "size_bytes": 7800000000
    }
   ],
   "downloads": null,
   "likes": null,
   "created_at": null,
   "updated_at": null,
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:unsloth/FLUX.2-klein-4B-GGUF",
   "source": "huggingface",
   "url": "https://huggingface.co/unsloth/FLUX.2-klein-4B-GGUF",
   "name": "FLUX.2-klein-4B-GGUF",
   "maker": "unsloth",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "gguf"
   ],
   "quant_tiers": [
    {
     "name": "Q8_0",
     "size_bytes": 4300000000
    },
    {
     "name": "Q6_K",
     "size_bytes": 3300000000
    },
    {
     "name": "Q5_K_M",
     "size_bytes": 2900000000
    },
    {
     "name": "Q4_K_M",
     "size_bytes": 2500000000
    },
    {
     "name": "Q3_K_M",
     "size_bytes": 2100000000
    },
    {
     "name": "Q2_K",
     "size_bytes": 1600000000
    }
   ],
   "downloads": 369398,
   "likes": 235,
   "created_at": "2026-01-15T17:14:51.000Z",
   "updated_at": "2026-01-16T15:46:37.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "ggml",
    "gguf",
    "text-to-image",
    "unsloth",
    "image-editing",
    "flux",
    "diffusion-single-file",
    "image-to-image",
    "en",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:leejet/FLUX.2-klein-4B-GGUF",
   "source": "huggingface",
   "url": "https://huggingface.co/leejet/FLUX.2-klein-4B-GGUF",
   "name": "FLUX.2-klein-4B-GGUF",
   "maker": "leejet",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "gguf"
   ],
   "quant_tiers": [
    {
     "name": "Q8_0",
     "size_bytes": 4300000000
    },
    {
     "name": "Q6_K",
     "size_bytes": 3300000000
    },
    {
     "name": "Q5_K_M",
     "size_bytes": 2900000000
    },
    {
     "name": "Q4_K_M",
     "size_bytes": 2500000000
    },
    {
     "name": "Q3_K_M",
     "size_bytes": 2100000000
    },
    {
     "name": "Q2_K",
     "size_bytes": 1600000000
    }
   ],
   "downloads": 68020,
   "likes": 15,
   "created_at": "2026-01-17T05:59:17.000Z",
   "updated_at": "2026-01-17T06:39:12.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "gguf",
    "text-to-image",
    "image-generation",
    "stable-diffusion.cpp",
    "en",
    "zh",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mflux-community/flux2-klein-4b-mflux-q4",
   "source": "huggingface",
   "url": "https://huggingface.co/mflux-community/flux2-klein-4b-mflux-q4",
   "name": "flux2-klein-4b-mflux-q4",
   "maker": "mflux-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "mlx"
   ],
   "quant_tiers": [],
   "downloads": 14456,
   "likes": 2,
   "created_at": "2026-08-03T09:25:50.000Z",
   "updated_at": "2026-09-26T08:42:39.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "mflux",
    "safetensors",
    "mlx",
    "apple-silicon",
    "quantized",
    "image-to-image",
    "flux2",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:ponpoke/flux2-klein-4b-uncensored-text-encoder",
   "source": "huggingface",
   "url": "https://huggingface.co/ponpoke/flux2-klein-4b-uncensored-text-encoder",
   "name": "flux2-klein-4b-uncensored-text-encoder",
   "maker": "ponpoke",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "text-encoder",
   "formats": [
    "gguf"
   ],
   "quant_tiers": [
    {
     "name": "bf16",
     "size_bytes": 8000000000
    },
    {
     "name": "Q8_0",
     "size_bytes": 4300000000
    },
    {
     "name": "Q4_K_M",
     "size_bytes": 2400000000
    }
   ],
   "downloads": 13817,
   "likes": 302,
   "created_at": "2026-05-01T15:38:46.000Z",
   "updated_at": "2026-05-02T11:35:01.000Z",
   "license": "other",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "safetensors",
    "gguf",
    "text-to-image",
    "flux2",
    "klein",
    "GGUF",
    "text-generation-inference",
    "uncensored",
    "abliterated",
    "abliteration",
    "en",
    "ja",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:other",
    "endpoints_compatible",
    "region:us",
    "conversational"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mflux-community/flux2-klein-4b-mflux-q8",
   "source": "huggingface",
   "url": "https://huggingface.co/mflux-community/flux2-klein-4b-mflux-q8",
   "name": "flux2-klein-4b-mflux-q8",
   "maker": "mflux-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "mlx"
   ],
   "quant_tiers": [],
   "downloads": 13311,
   "likes": 0,
   "created_at": "2026-08-03T09:28:29.000Z",
   "updated_at": "2026-09-26T08:42:43.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "mflux",
    "safetensors",
    "mlx",
    "apple-silicon",
    "quantized",
    "image-to-image",
    "flux2",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:litert-community/FLUX.2-klein-4B-LiteRT",
   "source": "huggingface",
   "url": "https://huggingface.co/litert-community/FLUX.2-klein-4B-LiteRT",
   "name": "FLUX.2-klein-4B-LiteRT",
   "maker": "litert-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "int8"
   ],
   "quant_tiers": [],
   "downloads": 11735,
   "likes": 9,
   "created_at": "2026-07-09T15:02:20.000Z",
   "updated_at": "2026-10-17T20:02:11.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "litert",
    "tflite",
    "text-to-image",
    "on-device",
    "diffusion-transformer",
    "int8",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "android"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Disty0/FLUX.2-klein-4B-SDNQ-4bit-dynamic",
   "source": "huggingface",
   "url": "https://huggingface.co/Disty0/FLUX.2-klein-4B-SDNQ-4bit-dynamic",
   "name": "FLUX.2-klein-4B-SDNQ-4bit-dynamic",
   "maker": "Disty0",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "4-bit"
   ],
   "quant_tiers": [],
   "downloads": 5438,
   "likes": 21,
   "created_at": "2026-01-15T21:58:55.000Z",
   "updated_at": "2026-03-27T17:26:35.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "safetensors",
    "sdnq",
    "flux",
    "4-bit",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "diffusers:Flux2KleinPipeline",
    "8-bit",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:adithya-balaji/FLUX.2-klein-4B-GGUF",
   "source": "huggingface",
   "url": "https://huggingface.co/adithya-balaji/FLUX.2-klein-4B-GGUF",
   "name": "FLUX.2-klein-4B-GGUF",
   "maker": "adithya-balaji",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "gguf"
   ],
   "quant_tiers": [
    {
     "name": "Q8_0",
     "size_bytes": 4300000000
    },
    {
     "name": "Q6_K",
     "size_bytes": 3300000000
    },
    {
     "name": "Q5_K_M",
     "size_bytes": 2900000000
    },
    {
     "name": "Q4_K_M",
     "size_bytes": 2500000000
    },
    {
     "name": "Q3_K_M",
     "size_bytes": 2100000000
    },
    {
     "name": "Q2_K",
     "size_bytes": 1600000000
    }
   ],
   "downloads": 2876,
   "likes": 1,
   "created_at": "2026-07-10T13:26:19.000Z",
   "updated_at": "2026-07-10T13:35:40.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "gguf",
    "text-to-image",
    "image-generation",
    "flux",
    "flux.2",
    "klein",
    "quantized",
    "stable-diffusion.cpp",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:aydin99/FLUX.2-klein-4B-int8",
   "source": "huggingface",
   "url": "https://huggingface.co/aydin99/FLUX.2-klein-4B-int8",
   "name": "FLUX.2-klein-4B-int8",
   "maker": "aydin99",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "int8"
   ],
   "quant_tiers": [],
   "downloads": 2625,
   "likes": 14,
   "created_at": "2026-01-15T20:58:39.000Z",
   "updated_at": "2026-01-15T21:35:41.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "safetensors",
    "flux",
    "flux2",
    "int8",
    "quantized",
    "quanto",
    "apple-silicon",
    "mps",
    "cuda",
    "text-to-image",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "8-bit",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mflux-community/flux2-klein-4b-mflux-q6",
   "source": "huggingface",
   "url": "https://huggingface.co/mflux-community/flux2-klein-4b-mflux-q6",
   "name": "flux2-klein-4b-mflux-q6",
   "maker": "mflux-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "mlx"
   ],
   "quant_tiers": [],
   "downloads": 1241,
   "likes": 0,
   "created_at": "2026-08-03T09:27:31.000Z",
   "updated_at": "2026-09-26T08:42:42.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "mflux",
    "safetensors",
    "mlx",
    "apple-silicon",
    "quantized",
    "image-to-image",
    "flux2",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mflux-community/flux2-klein-4b-mflux-bf16",
   "source": "huggingface",
   "url": "https://huggingface.co/mflux-community/flux2-klein-4b-mflux-bf16",
   "name": "flux2-klein-4b-mflux-bf16",
   "maker": "mflux-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "mlx",
    "bf16"
   ],
   "quant_tiers": [],
   "downloads": 972,
   "likes": 0,
   "created_at": "2026-08-20T08:21:26.000Z",
   "updated_at": "2026-09-26T08:42:45.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "mflux",
    "safetensors",
    "mlx",
    "apple-silicon",
    "image-to-image",
    "flux2",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:tonera/FLUX.2-klein-4B-Nunchaku",
   "source": "huggingface",
   "url": "https://huggingface.co/tonera/FLUX.2-klein-4B-Nunchaku",
   "name": "FLUX.2-klein-4B-Nunchaku",
   "maker": "tonera",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "quantized",
   "kind": "checkpoint",
   "formats": [
    "fp4",
    "int4"
   ],
   "quant_tiers": [],
   "downloads": 789,
   "likes": 6,
   "created_at": "2026-06-19T02:49:19.000Z",
   "updated_at": "2026-06-23T02:14:53.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "safetensors",
    "FLUX",
    "FLUX.2",
    "Klein",
    "quantization",
    "svdquant",
    "nunchaku",
    "fp4",
    "int4",
    "image-to-image",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:quantized:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "diffusers:Flux2KleinPipeline",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Comfy-Org/vae-text-encorder-for-flux-klein-4b",
   "source": "huggingface",
   "url": "https://huggingface.co/Comfy-Org/vae-text-encorder-for-flux-klein-4b",
   "name": "vae-text-encorder-for-flux-klein-4b",
   "maker": "Comfy-Org",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [],
   "quant_tiers": [],
   "downloads": 800986,
   "likes": 104,
   "created_at": "2026-01-15T03:24:40.000Z",
   "updated_at": "2026-08-17T06:14:50.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": null,
   "tags": [
    "diffusion-single-file",
    "comfyui",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Runpod/FLUX.2-klein-4B-mflux-4bit",
   "source": "huggingface",
   "url": "https://huggingface.co/Runpod/FLUX.2-klein-4B-mflux-4bit",
   "name": "FLUX.2-klein-4B-mflux-4bit",
   "maker": "Runpod",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "mlx",
    "4-bit"
   ],
   "quant_tiers": [],
   "downloads": 71661,
   "likes": 11,
   "created_at": "2026-02-16T12:35:08.000Z",
   "updated_at": "2026-04-10T10:10:12.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "mflux",
    "safetensors",
    "flux2-klein-4b",
    "text-to-image",
    "mlx",
    "flux2",
    "flux2-klein",
    "quantized",
    "4bit",
    "apple-silicon",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:unsloth/FLUX.2-klein-4B-FP8",
   "source": "huggingface",
   "url": "https://huggingface.co/unsloth/FLUX.2-klein-4B-FP8",
   "name": "FLUX.2-klein-4B-FP8",
   "maker": "unsloth",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "fp8"
   ],
   "quant_tiers": [],
   "downloads": 32774,
   "likes": 5,
   "created_at": "2026-07-17T02:32:42.000Z",
   "updated_at": "2026-10-05T08:01:35.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusion-single-file",
    "fp8",
    "unsloth",
    "quantized",
    "text-to-image",
    "image-editing",
    "flux",
    "image-to-image",
    "en",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:ZawShiShawn/gestura-flux2-klein-4b-litert-tflite",
   "source": "huggingface",
   "url": "https://huggingface.co/ZawShiShawn/gestura-flux2-klein-4b-litert-tflite",
   "name": "gestura-flux2-klein-4b-litert-tflite",
   "maker": "ZawShiShawn",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [],
   "quant_tiers": [],
   "downloads": 17710,
   "likes": 1,
   "created_at": "2026-08-24T13:20:26.000Z",
   "updated_at": "2026-09-18T15:38:32.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "litert",
    "tflite",
    "android",
    "on-device",
    "text-to-image",
    "image-editing",
    "multi-reference",
    "image-to-image",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "android"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mlx-community/FLUX.2-Klein-4B-4bit",
   "source": "huggingface",
   "url": "https://huggingface.co/mlx-community/FLUX.2-Klein-4B-4bit",
   "name": "FLUX.2-Klein-4B-4bit",
   "maker": "mlx-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "mlx",
    "4-bit"
   ],
   "quant_tiers": [],
   "downloads": 6694,
   "likes": 3,
   "created_at": "2026-05-29T13:36:56.000Z",
   "updated_at": "2026-05-29T13:37:12.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusion-single-file",
    "safetensors",
    "text-to-image",
    "image-editing",
    "flux",
    "image-to-image",
    "en",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mlx-community/FLUX.2-Klein-4B-3bit",
   "source": "huggingface",
   "url": "https://huggingface.co/mlx-community/FLUX.2-Klein-4B-3bit",
   "name": "FLUX.2-Klein-4B-3bit",
   "maker": "mlx-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "mlx"
   ],
   "quant_tiers": [],
   "downloads": 2635,
   "likes": 0,
   "created_at": "2026-05-29T12:27:11.000Z",
   "updated_at": "2026-05-29T12:58:20.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusion-single-file",
    "safetensors",
    "text-to-image",
    "image-editing",
    "flux",
    "image-to-image",
    "en",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mlx-community/FLUX.2-Klein-4B-6bit",
   "source": "huggingface",
   "url": "https://huggingface.co/mlx-community/FLUX.2-Klein-4B-6bit",
   "name": "FLUX.2-Klein-4B-6bit",
   "maker": "mlx-community",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "mlx"
   ],
   "quant_tiers": [],
   "downloads": 1034,
   "likes": 0,
   "created_at": "2026-05-29T13:37:52.000Z",
   "updated_at": "2026-05-29T14:29:37.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusion-single-file",
    "safetensors",
    "text-to-image",
    "image-editing",
    "flux",
    "image-to-image",
    "en",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:NO8D/HighResolution",
   "source": "huggingface",
   "url": "https://huggingface.co/NO8D/HighResolution",
   "name": "HighResolution",
   "maker": "NO8D",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [],
   "quant_tiers": [],
   "downloads": 908,
   "likes": 29,
   "created_at": "2026-03-04T12:48:35.000Z",
   "updated_at": "2026-08-25T05:06:31.000Z",
   "license": "other",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "template:diffusion-lora",
    "image-to-image",
    "LoRA",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:other",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:NO8D/Slider-toolkit-Klein4B",
   "source": "huggingface",
   "url": "https://huggingface.co/NO8D/Slider-toolkit-Klein4B",
   "name": "Slider-toolkit-Klein4B",
   "maker": "NO8D",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [],
   "quant_tiers": [],
   "downloads": 647,
   "likes": 10,
   "created_at": "2026-03-04T13:58:53.000Z",
   "updated_at": "2026-03-24T07:43:53.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "text-to-image",
    "template:diffusion-lora",
    "slider",
    "LoRA",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:AITRADER/FLUX2-klein-4B-mlx-4bit",
   "source": "huggingface",
   "url": "https://huggingface.co/AITRADER/FLUX2-klein-4B-mlx-4bit",
   "name": "FLUX2-klein-4B-mlx-4bit",
   "maker": "AITRADER",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "mlx",
    "4-bit"
   ],
   "quant_tiers": [],
   "downloads": 602,
   "likes": 2,
   "created_at": "2026-02-01T20:02:43.000Z",
   "updated_at": "2026-02-14T20:52:01.000Z",
   "license": null,
   "gated": false,
   "nsfw": null,
   "pipeline_tag": null,
   "tags": [
    "mflux",
    "safetensors",
    "mlx",
    "flux",
    "flux2",
    "image-generation",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "region:us"
   ],
   "files": [],
   "requires": [
    "apple-silicon"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:dtaddis/localimagegen-flux2-klein-4b-unity",
   "source": "huggingface",
   "url": "https://huggingface.co/dtaddis/localimagegen-flux2-klein-4b-unity",
   "name": "localimagegen-flux2-klein-4b-unity",
   "maker": "dtaddis",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [
    "int8"
   ],
   "quant_tiers": [],
   "downloads": 415,
   "likes": 0,
   "created_at": "2026-07-27T09:25:30.000Z",
   "updated_at": "2026-07-28T22:07:32.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "unity-sentis",
    "unity",
    "unity6",
    "inference-engine",
    "text-to-image",
    "flux",
    "flux.2",
    "uint8",
    "fp16",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [
    "unity"
   ],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:WaveCut/FLUX.2-klein-4B-OrbitQuant-W4A4",
   "source": "huggingface",
   "url": "https://huggingface.co/WaveCut/FLUX.2-klein-4B-OrbitQuant-W4A4",
   "name": "FLUX.2-klein-4B-OrbitQuant-W4A4",
   "maker": "WaveCut",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "finetune",
   "kind": "checkpoint",
   "formats": [],
   "quant_tiers": [],
   "downloads": 389,
   "likes": 1,
   "created_at": "2026-07-06T22:45:00.000Z",
   "updated_at": "2026-10-09T00:49:49.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": null,
   "tags": [
    "diffusers",
    "safetensors",
    "orbitquant",
    "quantized",
    "diffusion-transformer",
    "arxiv:2607.02461",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:finetune:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "diffusers:OrbitQuantComponentArtifact",
    "8-bit",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Limbicnation/pixel-art-lora",
   "source": "huggingface",
   "url": "https://huggingface.co/Limbicnation/pixel-art-lora",
   "name": "pixel-art-lora",
   "maker": "Limbicnation",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 6602,
   "likes": 62,
   "created_at": "2023-03-15T03:04:03.000Z",
   "updated_at": "2026-05-28T23:10:52.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "lora",
    "flux",
    "pixel-art",
    "game-asset",
    "sprite",
    "character-design",
    "text-to-image",
    "FLUX.2-klein-4B",
    "en",
    "dataset:Limbicnation/pixel-art-character",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:xocialize/tryon-FLUX.2-klein-4B-lora",
   "source": "huggingface",
   "url": "https://huggingface.co/xocialize/tryon-FLUX.2-klein-4B-lora",
   "name": "tryon-FLUX.2-klein-4B-lora",
   "maker": "xocialize",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 1085,
   "likes": 2,
   "created_at": "2026-07-15T18:53:57.000Z",
   "updated_at": "2026-07-15T18:54:05.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "lora",
    "flux.2",
    "flux2-klein",
    "virtual-try-on",
    "image-editing",
    "image-to-image",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:xocialize/consistence-edit-FLUX.2-klein-4B-lora",
   "source": "huggingface",
   "url": "https://huggingface.co/xocialize/consistence-edit-FLUX.2-klein-4B-lora",
   "name": "consistence-edit-FLUX.2-klein-4B-lora",
   "maker": "xocialize",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 830,
   "likes": 3,
   "created_at": "2026-07-14T15:10:13.000Z",
   "updated_at": "2026-07-14T15:10:42.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": null,
   "tags": [
    "diffusers",
    "lora",
    "flux.2",
    "flux2-klein",
    "image-editing",
    "mirror",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:KiwiMate/KiwiMate-Image-Mini-1.0",
   "source": "huggingface",
   "url": "https://huggingface.co/KiwiMate/KiwiMate-Image-Mini-1.0",
   "name": "KiwiMate-Image-Mini-1.0",
   "maker": "KiwiMate",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 667,
   "likes": 0,
   "created_at": "2026-08-25T20:42:37.000Z",
   "updated_at": "2026-09-21T20:47:10.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "image-generation",
    "flux",
    "lora",
    "image-to-image",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "endpoints_compatible",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Vip5200/Flux2Klein_4B_diff_loras",
   "source": "huggingface",
   "url": "https://huggingface.co/Vip5200/Flux2Klein_4B_diff_loras",
   "name": "Flux2Klein_4B_diff_loras",
   "maker": "Vip5200",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 567,
   "likes": 0,
   "created_at": "2026-08-15T06:59:56.000Z",
   "updated_at": "2026-08-15T06:59:56.000Z",
   "license": null,
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "text-to-image",
    "lora",
    "template:diffusion-lora",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:radames/FLUX.2-klein-Sana-Sprint",
   "source": "huggingface",
   "url": "https://huggingface.co/radames/FLUX.2-klein-Sana-Sprint",
   "name": "FLUX.2-klein-Sana-Sprint",
   "maker": "radames",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 567,
   "likes": 3,
   "created_at": "2026-09-18T06:57:49.000Z",
   "updated_at": "2026-09-18T07:06:37.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "lora",
    "text-to-image",
    "image-to-image",
    "flux2",
    "flux2-klein",
    "sana-sprint",
    "few-step",
    "real-time",
    "arxiv:2503.09641",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Sawata97/flux2_4b_koni_animestyle",
   "source": "huggingface",
   "url": "https://huggingface.co/Sawata97/flux2_4b_koni_animestyle",
   "name": "flux2_4b_koni_animestyle",
   "maker": "Sawata97",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 431,
   "likes": 9,
   "created_at": "2026-01-19T01:51:12.000Z",
   "updated_at": "2026-01-19T01:55:09.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "text-to-image",
    "lora",
    "template:diffusion-lora",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:Omnico/Flux2Klein_4B_diff_loras",
   "source": "huggingface",
   "url": "https://huggingface.co/Omnico/Flux2Klein_4B_diff_loras",
   "name": "Flux2Klein_4B_diff_loras",
   "maker": "Omnico",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 381,
   "likes": 0,
   "created_at": "2026-08-04T18:49:11.000Z",
   "updated_at": "2026-08-04T18:55:07.000Z",
   "license": null,
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "text-to-image",
    "lora",
    "template:diffusion-lora",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mikkoph/mikkoani-klein4b",
   "source": "huggingface",
   "url": "https://huggingface.co/mikkoph/mikkoani-klein4b",
   "name": "mikkoani-klein4b",
   "maker": "mikkoph",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 325,
   "likes": 4,
   "created_at": "2026-03-18T07:59:16.000Z",
   "updated_at": "2026-03-18T08:05:06.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "text-to-image",
    "lora",
    "template:diffusion-lora",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:mikkoph/mikkoph-klein4b",
   "source": "huggingface",
   "url": "https://huggingface.co/mikkoph/mikkoph-klein4b",
   "name": "mikkoph-klein4b",
   "maker": "mikkoph",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 320,
   "likes": 1,
   "created_at": "2026-03-01T14:58:52.000Z",
   "updated_at": "2026-03-01T15:07:17.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "text-to-image",
   "tags": [
    "diffusers",
    "text-to-image",
    "lora",
    "template:diffusion-lora",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:xocialize/outpaint-FLUX.2-klein-4B-lora",
   "source": "huggingface",
   "url": "https://huggingface.co/xocialize/outpaint-FLUX.2-klein-4B-lora",
   "name": "outpaint-FLUX.2-klein-4B-lora",
   "maker": "xocialize",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 219,
   "likes": 1,
   "created_at": "2026-07-14T15:33:40.000Z",
   "updated_at": "2026-07-14T15:33:45.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "lora",
    "flux.2",
    "flux2-klein",
    "outpainting",
    "image-editing",
    "image-to-image",
    "mirror",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  },
  {
   "id": "hf:xocialize/object-remove-FLUX.2-klein-4B-lora",
   "source": "huggingface",
   "url": "https://huggingface.co/xocialize/object-remove-FLUX.2-klein-4B-lora",
   "name": "object-remove-FLUX.2-klein-4B-lora",
   "maker": "xocialize",
   "base": "black-forest-labs/FLUX.2-klein-4B",
   "relation": "adapter",
   "kind": "lora",
   "formats": [],
   "quant_tiers": [],
   "downloads": 185,
   "likes": 2,
   "created_at": "2026-07-14T15:20:03.000Z",
   "updated_at": "2026-07-14T15:20:08.000Z",
   "license": "apache-2.0",
   "gated": false,
   "nsfw": null,
   "pipeline_tag": "image-to-image",
   "tags": [
    "diffusers",
    "lora",
    "flux.2",
    "flux2-klein",
    "object-removal",
    "inpainting",
    "image-editing",
    "image-to-image",
    "mirror",
    "base_model:black-forest-labs/FLUX.2-klein-4B",
    "base_model:adapter:black-forest-labs/FLUX.2-klein-4B",
    "license:apache-2.0",
    "region:us"
   ],
   "files": [],
   "requires": [],
   "family": "flux2-klein-4b"
  }
 ],
 "fetched_at": "2026-10-17T00:00:00Z",
 "sources": {
  "huggingface": "ok",
  "civitai": "no-token"
 }
};
