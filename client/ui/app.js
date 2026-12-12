'use strict';

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const THEME_KEY = 'deepupgrade.theme';
const PINS_KEY = 'deepupgrade.pins';
const FEEDBACK_KEY = 'deepupgrade.feedback';
const WORKSPACES_KEY = 'deepupgrade.workspaces';
const CONTEXT_CALIB_KEY = 'deepupgrade.contextCalib';

const STARTER_PROMPTS = [
  { label: 'Разобрать и улучшить код', prompt: 'Разбери этот код, найди узкие места и предложи чистый рефакторинг:\n\n' },
  { label: 'Сравнить варианты', prompt: 'Сравни два подхода в таблице с плюсами, минусами и итоговой рекомендацией: ' },
  { label: 'Составить пошаговый план', prompt: 'Составь чёткий пошаговый план действий для задачи: ' },
  { label: 'Объяснить простыми словами', prompt: 'Объясни простыми словами и на коротком примере, как работает ' }
];

function loadJsonStore(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : fallback;
  } catch {
    return fallback;
  }
}

function saveJsonStore(key, val) {
  try {
    localStorage.setItem(key, JSON.stringify(val));
  } catch { /* ignore */ }
}

const state = {
  accounts: [],
  browsers: [],
  data: {
    activeAccountId: null,
    activeChatId: null,
    idleSleepMinutes: 5,
    agentOutputLimit: 10000,
    userMemory: '',
    skills: [],
    chats: [],
    presets: []
  },
  browserStatus: null,
  streamingChatId: null,
  streamPhase: 'idle',
  streamTargetThinking: '',
  streamTargetContent: '',
  streamShownThinking: '',
  streamShownContent: '',
  thinkingAutoClosed: false,
  captchaOpen: false,
  captchaMeta: null,
  captchaAccountId: null,
  captchaPollTimer: null,
  captchaSeen: false,
  captchaMoveAt: 0,
  streamStage: '',
  agentStopRequested: false,
  pendingApproval: null,
  pendingQuestion: null,
  expiredAccounts: new Set(),
  // Счётчики последнего хода: контекст, токены, скорость генерации.
  usage: null,
  // Калибровка контекстного окна и токенизатора (сохраняется между ходами).
  contextCalib: loadJsonStore(CONTEXT_CALIB_KEY, null),
  usageTimer: null,
  // Перебор закреплённых сообщений при переходе по ним.
  pinCursor: 0,
  pinCursorChat: null,
  justCreatedChatId: null,
  settingsTab: 'general',
  themeRotation: 0,
  savedWorkspaces: loadJsonStore(WORKSPACES_KEY, []),
  searchQuery: '',
  pins: loadJsonStore(PINS_KEY, {}),
  feedback: loadJsonStore(FEEDBACK_KEY, {}),
  artifact: {
    open: false,
    title: 'Артефакт',
    lang: 'text',
    code: '',
    tab: 'code'
  }
};

const el = (id) => document.getElementById(id);

function escapeHtml(text) {
  return String(text || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

const ROTATING_PROMPTS = [
  'Разбери код и найди, что можно упростить…',
  'Сравни два решения по плюсам, минусам и рискам…',
  'Напиши рабочий скрипт без заглушек для задачи…',
  'Объясни простыми словами, как это устроено внутри…',
  'Составь чёткий план действий по шагам…',
  'Найди ошибку в логе и предложи минимальный фикс…'
];

let promptIdx = 0;
let asciiDraw = null;
let asciiRipple = null;

function syncPlaceholderVisibility() {
  const ph = el('prompt-placeholder');
  const ta = el('prompt-input');
  if (!ph || !ta) return;
  ph.classList.toggle('is-hidden', ta.value.length > 0);
}

function startPlaceholderCycle() {
  const ph = el('prompt-placeholder');
  if (!ph) return;
  ph.textContent = ROTATING_PROMPTS[0];
  setInterval(() => {
    const ta = el('prompt-input');
    if (ta && ta.value.length > 0) return;
    ph.classList.add('is-fading');
    setTimeout(() => {
      promptIdx = (promptIdx + 1) % ROTATING_PROMPTS.length;
      ph.textContent = ROTATING_PROMPTS[promptIdx];
      ph.classList.remove('is-fading');
    }, 380);
  }, 5000);
}

function initAsciiBackground() {
  const canvas = el('ascii-bg');
  const host = el('chat-canvas');
  if (!canvas || !host) return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;

  const glyphs = ['·', ':', '+', '.', '×', '∘'];
  const step = 17;
  let width = 0;
  let height = 0;
  let dpr = 1;
  let targetX = -9999;
  let targetY = -9999;
  let curX = -9999;
  let curY = -9999;
  let rafId = 0;
  let rippleStart = 0;
  let rippleOriginX = 0;
  let rippleOriginY = 0;
  const RIPPLE_DURATION = 900;

  const resize = () => {
    const rect = host.getBoundingClientRect();
    dpr = Math.min(window.devicePixelRatio || 1, 2);
    width = Math.max(1, Math.floor(rect.width));
    height = Math.max(1, Math.floor(rect.height));
    canvas.width = Math.floor(width * dpr);
    canvas.height = Math.floor(height * dpr);
  };

  const draw = () => {
    rafId = 0;
    if (width <= 1 || height <= 1) resize();

    curX += (targetX - curX) * 0.16;
    curY += (targetY - curY) * 0.16;

    const now = performance.now();
    const rippleElapsed = rippleStart ? now - rippleStart : RIPPLE_DURATION + 1;
    const rippleActive = rippleStart > 0 && rippleElapsed < RIPPLE_DURATION;
    if (!rippleActive && rippleStart > 0) rippleStart = 0;

    const isEmpty = host.classList.contains('is-empty');
    const isLight = document.documentElement.getAttribute('data-theme') === 'light';
    const rgb = isLight ? '23, 23, 23' : '242, 242, 242';
    const baseAlpha = isLight ? (isEmpty ? 0.085 : 0.052) : (isEmpty ? 0.032 : 0.02);

    const rippleT = rippleActive ? rippleElapsed / RIPPLE_DURATION : 1;
    const rippleEased = 1 - Math.pow(1 - rippleT, 2.2);
    const maxRadius = Math.hypot(width, height) * 0.72;
    const waveRadius = rippleEased * maxRadius;
    const waveBand = 96;
    const waveFade = rippleActive ? Math.pow(1 - rippleT, 1.5) : 0;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, height);
    ctx.font = '11px ui-monospace, Consolas, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';

    const radius = 135;
    const cols = Math.ceil(width / step);
    const rows = Math.ceil(height / step);

    for (let r = 0; r < rows; r++) {
      const y0 = r * step + step * 0.5;
      for (let c = 0; c < cols; c++) {
        const x0 = c * step + step * 0.5;
        let x = x0;
        let y = y0;
        const seed = (c * 73856093 ^ r * 19349663) >>> 0;
        let idx = seed % glyphs.length;
        let alpha = baseAlpha;

        const dx = x0 - curX;
        const dy = y0 - curY;
        const dist2 = dx * dx + dy * dy;
        if (dist2 < radius * radius) {
          const factor = 1 - Math.sqrt(dist2) / radius;
          alpha += factor * factor * (isLight ? 0.21 : 0.11);
          if (factor > 0.45) idx = (idx + 2) % glyphs.length;
        }

        if (rippleActive) {
          const rx = x0 - rippleOriginX;
          const ry = y0 - rippleOriginY;
          const rDist = Math.hypot(rx, ry);
          const ringDelta = Math.abs(rDist - waveRadius);
          if (ringDelta < waveBand) {
            const crest = Math.cos((ringDelta / waveBand) * (Math.PI * 0.5));
            const pulse = crest * crest * waveFade;
            alpha += pulse * (isLight ? 0.26 : 0.18);
            if (rDist > 1) {
              const push = pulse * 5.5;
              x += (rx / rDist) * push;
              y += (ry / rDist) * push;
            }
            if (pulse > 0.25) idx = (idx + 3) % glyphs.length;
          }
        }

        ctx.fillStyle = `rgba(${rgb}, ${alpha.toFixed(3)})`;
        ctx.fillText(glyphs[idx], x, y);
      }
    }

    if (rippleActive || Math.abs(targetX - curX) > 0.6 || Math.abs(targetY - curY) > 0.6) {
      rafId = requestAnimationFrame(draw);
    }
  };

  const schedule = () => {
    if (!rafId) {
      rafId = requestAnimationFrame(draw);
    }
  };

  host.addEventListener('mousemove', (e) => {
    const rect = host.getBoundingClientRect();
    targetX = e.clientX - rect.left;
    targetY = e.clientY - rect.top;
    if (curX < -5000) {
      curX = targetX;
      curY = targetY;
    }
    schedule();
  });

  host.addEventListener('mouseleave', () => {
    targetX = -9999;
    targetY = -9999;
    schedule();
  });

  window.addEventListener('resize', () => {
    resize();
    schedule();
  });

  asciiRipple = (originX, originY) => {
    if (width <= 1 || height <= 1) resize();
    rippleOriginX = typeof originX === 'number' ? originX : width * 0.5;
    rippleOriginY = typeof originY === 'number' ? originY : height * 0.72;
    rippleStart = performance.now();
    schedule();
  };

  asciiDraw = () => {
    resize();
    schedule();
  };
  resize();
  schedule();
}

function applyTheme(theme) {
  const next = theme === 'light' ? 'light' : 'dark';
  document.documentElement.setAttribute('data-theme', next);
  try {
    localStorage.setItem(THEME_KEY, next);
  } catch { /* ignore */ }
  if (asciiDraw) asciiDraw();
}

function toggleThemeWithTransition() {
  const cur = document.documentElement.getAttribute('data-theme') || 'dark';
  const next = cur === 'dark' ? 'light' : 'dark';

  state.themeRotation += 360;
  const iconWrap = el('theme-icon-wrap');
  if (iconWrap) {
    iconWrap.style.transform = `rotate(${state.themeRotation}deg)`;
  }

  const btn = el('btn-toggle-theme');
  const rect = btn ? btn.getBoundingClientRect() : null;
  const cx = rect ? rect.left + rect.width * 0.5 : window.innerWidth * 0.1;
  const cy = rect ? rect.top + rect.height * 0.5 : window.innerHeight * 0.9;
  const maxR = Math.hypot(Math.max(cx, window.innerWidth - cx), Math.max(cy, window.innerHeight - cy));

  const reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (typeof document.startViewTransition === 'function' && !reduced) {
    const vt = document.startViewTransition(() => {
      applyTheme(next);
    });
    vt.ready.then(() => {
      document.documentElement.animate(
        {
          clipPath: [`circle(0px at ${cx}px ${cy}px)`, `circle(${Math.ceil(maxR)}px at ${cx}px ${cy}px)`]
        },
        {
          duration: 460,
          easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
          pseudoElement: '::view-transition-new(root)'
        }
      );
    }).catch(() => {});
  } else {
    applyTheme(next);
  }
}

function initTheme() {
  let saved = 'dark';
  try {
    saved = localStorage.getItem(THEME_KEY) || 'dark';
  } catch { /* ignore */ }
  applyTheme(saved);
}

function renderInlineMarkdown(text) {
  const tokens = [];
  const stash = (html) => {
    const idx = tokens.length;
    tokens.push(html);
    return `\u0000TOK${idx}\u0000`;
  };

  let s = String(text || '').replace(/`+([^`]+?)`+/g, (_, code) => stash(`<code>${escapeHtml(code)}</code>`));
  s = escapeHtml(s);
  s = s.replace(/\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g, (_, label, url) =>
    `<a href="${stash(url)}" target="_blank" rel="noreferrer">${label}</a>`
  );
  s = s.replace(/(^|[\s(])(https?:\/\/[^\s<)]+)/g, (_, lead, url) =>
    lead + stash(`<a href="${url}" target="_blank" rel="noreferrer">${url}</a>`)
  );
  s = s.replace(/~~([^~]+)~~/g, '<del>$1</del>');
  s = s.replace(/\*\*\*([\s\S]+?)\*\*\*/g, '<strong><em>$1</em></strong>');
  s = s.replace(/\*\*([\s\S]+?)\*\*/g, '<strong>$1</strong>');
  s = s.replace(/__([\s\S]+?)__/g, '<strong>$1</strong>');
  s = s.replace(/(^|[^\w*])\*([^\s*][^*]*?)\*(?=[^\w*]|$)/g, '$1<em>$2</em>');
  s = s.replace(/(^|[^\w_])_([^\s_][^_]*?)_(?=[^\w_]|$)/g, '$1<em>$2</em>');

  return s.replace(/\u0000TOK(\d+)\u0000/g, (_, idx) => tokens[Number(idx)] || '');
}

function isTableSepLine(line) {
  const trimmed = String(line || '').trim();
  if (!trimmed || !trimmed.includes('-')) return false;
  const cells = trimmed.replace(/^\|/, '').replace(/\|$/, '').split('|');
  if (cells.length < 1) return false;
  return cells.every((c) => /^\s*:?-{1,}:?\s*$/.test(c)) && (trimmed.includes('|') || cells.length >= 2);
}

function parseTableRow(line) {
  const clean = String(line || '').trim().replace(/^\|/, '').replace(/\|$/, '');
  const cells = [];
  let cur = '';
  for (let i = 0; i < clean.length; i++) {
    if (clean[i] === '\\' && clean[i + 1] === '|') {
      cur += '|';
      i += 1;
    } else if (clean[i] === '|') {
      cells.push(cur.trim());
      cur = '';
    } else {
      cur += clean[i];
    }
  }
  cells.push(cur.trim());
  return cells;
}

function parseTableAligns(sepLine, colCount) {
  const cells = parseTableRow(sepLine);
  const aligns = [];
  for (let i = 0; i < colCount; i++) {
    const c = (cells[i] || '').trim();
    if (c.startsWith(':') && c.endsWith(':')) aligns.push('center');
    else if (c.endsWith(':')) aligns.push('right');
    else if (c.startsWith(':')) aligns.push('left');
    else aligns.push('');
  }
  return aligns;
}

function renderTable(lines) {
  const headers = parseTableRow(lines[0]);
  const aligns = parseTableAligns(lines[1], headers.length);
  const rows = lines.slice(2).filter((l) => l.includes('|')).map(parseTableRow);
  const alignAttr = (idx) => (aligns[idx] ? ` style="text-align:${aligns[idx]}"` : '');
  const thead = '<thead><tr>' + headers.map((h, idx) => `<th${alignAttr(idx)}>${renderInlineMarkdown(h)}</th>`).join('') + '</tr></thead>';
  const tbody = '<tbody>' + rows.map((r) =>
    '<tr>' + headers.map((_, idx) => `<td${alignAttr(idx)}>${renderInlineMarkdown(r[idx] || '')}</td>`).join('') + '</tr>'
  ).join('') + '</tbody>';
  return `<div class="md-table-wrap"><table class="md-table">${thead}${tbody}</table></div>`;
}

function isHrLine(line) {
  return /^\s*(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})\s*$/.test(line);
}

function renderListGroup(lines, startIdx) {
  const firstMatch = lines[startIdx].match(/^(\s*)([-*+]|\d+[.)])\s+(.*)$/);
  const baseIndent = firstMatch[1].length;
  const ordered = /^\d+[.)]$/.test(firstMatch[2]);
  const tag = ordered ? 'ol' : 'ul';
  const items = [];
  let i = startIdx;

  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) break;
    const m = line.match(/^(\s*)([-*+]|\d+[.)])\s+(.*)$/);
    if (!m) break;
    const indent = m[1].length;
    const isOrd = /^\d+[.)]$/.test(m[2]);

    if (indent < baseIndent || (indent === baseIndent && isOrd !== ordered)) {
      break;
    }

    if (indent > baseIndent) {
      if (items.length > 0) {
        const sub = renderListGroup(lines, i);
        items[items.length - 1].children.push(sub.html);
        i = sub.nextIdx;
        continue;
      }
      break;
    }

    let body = m[3];
    let taskAttr = '';
    let taskPrefix = '';
    const taskMatch = body.match(/^\[( |x|X)\]\s+(.*)$/);
    if (taskMatch && !ordered) {
      const checked = taskMatch[1].toLowerCase() === 'x';
      taskAttr = ' class="md-task"';
      taskPrefix = `<span class="md-task-box${checked ? ' is-checked' : ''}">${checked ? '<svg width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.2"><path d="m3.5 8.5 3 3 6-6.5"/></svg>' : ''}</span>`;
      body = taskMatch[2];
    }

    items.push({ html: `${taskPrefix}${renderInlineMarkdown(body)}`, attr: taskAttr, children: [] });
    i += 1;
  }

  const inner = items.map((it) => `<li${it.attr}>${it.html}${it.children.join('')}</li>`).join('');
  return { html: `<${tag}>${inner}</${tag}>`, nextIdx: i };
}

function renderBlockMarkdown(segment) {
  const lines = segment.replace(/\r\n?/g, '\n').split('\n');
  let html = '';
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    const trimmed = line.trim();
    if (!trimmed) {
      i += 1;
      continue;
    }

    const hMatch = trimmed.match(/^(#{1,6})\s+(.+?)\s*#*$/);
    if (hMatch) {
      const lvl = hMatch[1].length;
      html += `<h${lvl}>${renderInlineMarkdown(hMatch[2])}</h${lvl}>`;
      i += 1;
      continue;
    }

    if (isHrLine(line)) {
      html += '<hr>';
      i += 1;
      continue;
    }

    if (i + 1 < lines.length && line.includes('|') && isTableSepLine(lines[i + 1])) {
      const tLines = [line, lines[i + 1]];
      let j = i + 2;
      while (j < lines.length && lines[j].trim() && lines[j].includes('|')) {
        tLines.push(lines[j]);
        j += 1;
      }
      html += renderTable(tLines);
      i = j;
      continue;
    }

    if (/^\s*>\s?/.test(line)) {
      const qLines = [];
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        qLines.push(lines[i].replace(/^\s*>\s?/, ''));
        i += 1;
      }
      html += `<blockquote>${renderBlockMarkdown(qLines.join('\n'))}</blockquote>`;
      continue;
    }

    if (/^\s*(?:[-*+]|\d+[.)])\s+/.test(line)) {
      const res = renderListGroup(lines, i);
      html += res.html;
      i = res.nextIdx;
      continue;
    }

    const pLines = [];
    while (i < lines.length) {
      const cur = lines[i];
      const curTrim = cur.trim();
      if (!curTrim) break;
      if (/^#{1,6}\s+/.test(curTrim) || isHrLine(cur) || /^\s*>\s?/.test(cur) || /^\s*(?:[-*+]|\d+[.)])\s+/.test(cur)) {
        break;
      }
      if (i + 1 < lines.length && cur.includes('|') && isTableSepLine(lines[i + 1])) {
        break;
      }
      pLines.push(cur);
      i += 1;
    }
    if (pLines.length) {
      html += `<p>${pLines.map(renderInlineMarkdown).join('<br>')}</p>`;
    } else {
      i += 1;
    }
  }

  return html;
}

function renderCodeBlock(lang, code, streamingPartial = false) {
  const cleanLang = lang || 'text';
  const encoded = encodeURIComponent(code);
  const lineCount = code.split('\n').length;
  const shouldCollapse = !streamingPartial && lineCount > 14;
  const previewable = ['html', 'htm', 'svg'].includes(cleanLang.toLowerCase());

  return `
    <div class="code-wrap${shouldCollapse ? ' is-collapsed' : ''}" data-lines="${lineCount}">
      <div class="code-head">
        <span>${escapeHtml(cleanLang)}${streamingPartial ? ' · генерация…' : ''}</span>
        <div class="code-head-actions">
          ${!streamingPartial ? `<button class="btn-icon-sm open-artifact-btn" data-lang="${escapeHtml(cleanLang)}" data-code="${encoded}" title="${previewable ? 'Превью в панели' : 'Открыть в панели'}" aria-label="Открыть в панели"><svg class="ico" viewBox="0 0 16 16"><rect x="2.5" y="3" width="11" height="10" rx="1.6"/><line x1="9.5" y1="3" x2="9.5" y2="13"/></svg></button>` : ''}
          <button class="btn-icon-sm copy-code-btn" data-code="${encoded}" title="Копировать код" aria-label="Копировать код"><svg class="ico" viewBox="0 0 16 16"><rect x="5" y="5" width="8.5" height="8.5" rx="1.6"/><path d="M11 5V3.5A1.5 1.5 0 0 0 9.5 2h-6A1.5 1.5 0 0 0 2 3.5v6A1.5 1.5 0 0 0 3.5 11H5"/></svg></button>
        </div>
      </div>
      <pre><code>${escapeHtml(code)}</code></pre>
      ${shouldCollapse ? `<div class="code-expand-bar"><button class="btn-ghost-sm code-expand-btn">Развернуть код (${lineCount} строк)</button></div>` : ''}
    </div>`;
}

const ALLOWED_AGENT_TOOLS = new Set([
  'read', 'read_file', 'view_file',
  'write', 'write_file', 'create_file',
  'edit', 'edit_file',
  'shell', 'bash', 'sh', 'powershell', 'cmd', 'exec', 'terminal',
  'memory', 'remember', 'recall',
  'question', 'ask',
  'subagent', 'spawn_subagent', 'delegate'
]);

function isToolJsonCandidate(rawBody) {
  try {
    const parsed = JSON.parse(String(rawBody || '').trim());
    return !!(parsed && typeof parsed === 'object' && typeof parsed.tool === 'string' && ALLOWED_AGENT_TOOLS.has(parsed.tool.trim()));
  } catch {
    return false;
  }
}

function stripToolBlocks(raw, isStreaming = false) {
  let s = String(raw || '');
  if (window.DeepUpgradeDsml?.stripMarkup) {
    s = window.DeepUpgradeDsml.stripMarkup(s, isStreaming);
  }
  s = s.replace(/```json:tool\b[\s\S]*?```/gi, '');
  s = s.replace(/```json\b\s*([\s\S]*?)```/gi, (full, body) => (isToolJsonCandidate(body) ? '' : full));

  if (isStreaming) {
    s = s.replace(/(?:^|\r?\n)`{1,2}$/, '');
    const fences = s.match(/```/g);
    if (fences && fences.length % 2 === 1) {
      const lastFence = s.lastIndexOf('```');
      const tail = s.slice(lastFence);
      const afterTicks = tail.slice(3);
      const nlIdx = afterTicks.indexOf('\n');
      const header = (nlIdx === -1 ? afterTicks : afterTicks.slice(0, nlIdx)).trim().toLowerCase();
      const body = nlIdx === -1 ? '' : afterTicks.slice(nlIdx + 1).trim();

      const headerCouldBeTool =
        header === '' ||
        'json:tool'.startsWith(header) ||
        header.startsWith('json:tool');

      if (nlIdx === -1) {
        if (headerCouldBeTool || header.length < 14) {
          s = s.slice(0, lastFence);
        }
      } else if (header.startsWith('json:tool')) {
        s = s.slice(0, lastFence);
      } else if (header === 'json') {
        if (
          !body ||
          (body.startsWith('{') && (/"tool"\s*:/.test(body) || !/"(?!tool\b)[a-zA-Z0-9_]+"\s*:/.test(body.slice(0, 80))))
        ) {
          s = s.slice(0, lastFence);
        }
      }
    }
  }
  return s.trim();
}

function renderMarkdown(raw, isStreaming = false) {
  let src = stripToolBlocks(raw, isStreaming);
  if (!src) return '';
  let hasUnclosedFence = false;

  if (isStreaming) {
    const fenceMatches = src.match(/```/g);
    if (fenceMatches && fenceMatches.length % 2 === 1) {
      hasUnclosedFence = true;
      src += '\n```';
    }
  }

  const normalized = src.replace(/\r\n?/g, '\n');
  const parts = normalized.split(/```([^\n`]*)\n?([\s\S]*?)```/g);
  let html = '';
  for (let i = 0; i < parts.length; i++) {
    if (i % 3 === 0) {
      if (parts[i].trim()) {
        html += renderBlockMarkdown(parts[i]);
      }
    } else if (i % 3 === 1) {
      const isLastPartial = hasUnclosedFence && i + 2 >= parts.length - 1;
      html += renderCodeBlock(parts[i].trim(), parts[i + 1] || '', isLastPartial);
      i += 1;
    }
  }
  return html;
}

function extractFirstArtifact(content) {
  const match = stripToolBlocks(content, false).match(/```([a-zA-Z0-9_-]*)\n([\s\S]*?)```/);
  if (!match) return null;
  return {
    lang: match[1] || 'text',
    code: match[2] || ''
  };
}

function openArtifactPanel(title, lang, code) {
  const cleanLang = (lang || 'text').toLowerCase();
  const previewable = ['html', 'htm', 'svg'].includes(cleanLang);
  state.artifact = {
    open: true,
    title: title || 'Артефакт',
    lang: cleanLang,
    code: code || '',
    tab: previewable ? 'preview' : 'code'
  };
  renderArtifactPanel();
}

function closeArtifactPanel() {
  state.artifact.open = false;
  renderArtifactPanel();
}

function renderArtifactPanel() {
  const panel = el('artifact-panel');
  if (!state.artifact.open) {
    panel.classList.add('hidden');
    return;
  }
  panel.classList.remove('hidden');
  el('artifact-title').textContent = state.artifact.title;
  el('artifact-lang').textContent = state.artifact.lang;

  const previewable = ['html', 'htm', 'svg'].includes(state.artifact.lang);
  const tabCode = el('tab-artifact-code');
  const tabPrev = el('tab-artifact-preview');
  const codeView = el('artifact-code-view');
  const prevFrame = el('artifact-preview-frame');

  tabPrev.classList.toggle('hidden', !previewable);
  const showPreview = previewable && state.artifact.tab === 'preview';

  tabCode.classList.toggle('active', !showPreview);
  tabCode.setAttribute('aria-selected', !showPreview ? 'true' : 'false');
  tabPrev.classList.toggle('active', showPreview);
  tabPrev.setAttribute('aria-selected', showPreview ? 'true' : 'false');

  codeView.querySelector('code').textContent = state.artifact.code;
  codeView.classList.toggle('hidden', showPreview);
  prevFrame.classList.toggle('hidden', !showPreview);

  if (showPreview) {
    const htmlDoc = state.artifact.lang === 'svg'
      ? `<!DOCTYPE html><html><body style="margin:16px;display:flex;justify-content:center;align-items:center;min-height:90vh;background:#fff;">${state.artifact.code}</body></html>`
      : state.artifact.code;
    prevFrame.srcdoc = htmlDoc;
  } else {
    prevFrame.srcdoc = '';
  }
}

function activeAccount() {
  const list = state.accounts || [];
  // Идентификатор в client-data.json может устареть (например, после смены
  // схемы) — тогда берём первый доступный аккаунт, чтобы действия работали.
  return list.find((a) => a.id === state.data.activeAccountId) || list[0] || null;
}

function activeChat() {
  return state.data.chats.find((c) => c.id === state.data.activeChatId) || null;
}

/**
 * Вход в аккаунт: открывается видимое окно браузера, ждём входа.
 * Используется и в карточке аккаунта, и в баннере «сессия истекла».
 */
async function runAccountLogin(acc, button) {
  if (!acc) return;
  const restore = () => {
    if (!button) return;
    button.disabled = false;
    button.textContent = 'Войти';
  };
  if (button) {
    button.disabled = true;
    button.textContent = 'Ожидание…';
  }
  showBanner('Открылось окно браузера — войдите в аккаунт DeepSeek. Приложение продолжит работу, как только откроется чат.');
  try {
    const updated = await invoke('login_account', { accountId: acc.id });
    const idx = state.accounts.findIndex((a) => a.id === updated.id);
    if (idx !== -1) state.accounts[idx] = updated;
    state.expiredAccounts.delete(acc.id);
    renderAccountsModal();
    renderAll();
    showBanner('Вход выполнен, аккаунт снова активен.');
  } catch (err) {
    showBanner(String(err), { error: true });
  } finally {
    restore();
  }
}

/**
 * Статус аккаунта в списке. После истечения сессии DeepSeek это должно быть
 * видно сразу, а не выясняться по сообщению об ошибке.
 */
function accountStatusLabel(acc) {
  if (!acc) return '';
  if (state.expiredAccounts.has(acc.id)) return 'Требуется вход: сессия истекла';
  if (!acc.hasProfile) return 'Нужен вход';
  return 'Готов к работе';
}

/**
 * DeepSeek открыл страницу входа — сессия аккаунта истекла.
 * Показываем это явно, а не общим «поле ввода не появилось».
 */
function isSessionExpiredError(text) {
  return /сессия\s+аккаунта\s+истекла|страниц[ау]\s+входа|истекла:\s*DeepSeek/i.test(String(text || ''));
}

/** Помечает аккаунт как требующий повторного входа. */
function markAccountExpired(text, accountId = null) {
  if (!isSessionExpiredError(text)) return false;
  const acc = accountId
    ? state.accounts.find((item) => item.id === accountId)
    : activeAccount();
  if (acc) state.expiredAccounts.add(acc.id);
  return true;
}

function showBanner(text, options = {}) {
  const area = el('banner-area');
  if (!text) {
    area.classList.add('hidden');
    area.innerHTML = '';
    return;
  }
  area.classList.remove('hidden');
  area.classList.toggle('error', !!options.error);
  area.innerHTML = '';

  const span = document.createElement('span');
  span.textContent = text;
  area.appendChild(span);

  const actions = document.createElement('div');
  actions.className = 'list-card-actions';

  if (options.login) {
    const acc = options.accountId
      ? state.accounts.find((item) => item.id === options.accountId)
      : activeAccount();
    if (acc) {
      const btn = document.createElement('button');
      btn.className = 'btn-secondary';
      btn.textContent = 'Войти заново';
      btn.onclick = () => runAccountLogin(acc, btn);
      actions.appendChild(btn);
    }
  }

  if (options.openBrowser) {
    const btn = document.createElement('button');
    btn.className = 'btn-secondary';
    btn.textContent = 'Открыть окно';
    btn.onclick = () => openBrowserWindow(true, options.accountId);
    actions.appendChild(btn);
  }

  const close = document.createElement('button');
  close.className = 'btn-ghost-sm';
  close.textContent = 'Скрыть';
  close.onclick = () => showBanner('');
  actions.appendChild(close);
  area.appendChild(actions);
}

function renderSidebar() {
  const acc = activeAccount();
  el('sidebar-account-label').textContent = acc ? acc.label : 'Выбрать аккаунт';

  const stText = el('browser-status-text');
  if (stText) {
    const st = state.browserStatus;
    if (!acc) stText.textContent = 'Нет активного аккаунта';
    else if (!st || !st.running) stText.textContent = 'Не запущена · 0 МБ';
    else if (st.windowed) stText.textContent = `Окно открыто · ${st.memoryMb ? Math.round(st.memoryMb) + ' МБ' : 'активно'}`;
    else stText.textContent = `Активна в фоне · ${st.memoryMb ? Math.round(st.memoryMb) + ' МБ' : 'готово'}`;
  }

  const list = el('chat-list');
  list.innerHTML = '';
  const query = state.searchQuery.trim().toLowerCase();
  const filtered = state.data.chats.filter((c) => {
    if (!query) return true;
    return c.title.toLowerCase().includes(query) ||
      c.messages.some((m) => m.content.toLowerCase().includes(query));
  });

  if (query && !filtered.length) {
    const empty = document.createElement('div');
    empty.className = 'chat-search-empty';
    empty.textContent = 'Ничего не найдено';
    list.appendChild(empty);
    return;
  }

  filtered.forEach((chat, idx) => {
    const item = document.createElement('div');
    const isJustCreated = chat.id === state.justCreatedChatId;
    const isSub = !!chat.parentChatId;
    item.className = 'chat-item' +
      (chat.id === state.data.activeChatId ? ' active' : '') +
      (isSub ? ' is-subagent' : '') +
      (isJustCreated ? ' is-new' : '') +
      (query ? ' is-search-hit' : '');
    if (query) {
      item.style.animationDelay = `${Math.min(idx, 10) * 20}ms`;
    }
    item.tabIndex = 0;
    item.onclick = () => selectChat(chat.id);
    item.onkeydown = (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        selectChat(chat.id);
      }
    };

    if (isSub) {
      const subIco = document.createElement('span');
      subIco.className = 'chat-sub-ico';
      subIco.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M5 3v6a2 2 0 0 0 2 2h5M9.5 8.5 12 11l-2.5 2.5"/></svg>';
      item.appendChild(subIco);
    }

    const title = document.createElement('span');
    title.className = 'chat-item-title';
    title.textContent = chat.title;
    item.appendChild(title);

    const actions = document.createElement('div');
    actions.className = 'chat-item-actions';

    const ren = document.createElement('button');
    ren.className = 'btn-icon-sm';
    ren.title = 'Переименовать';
    ren.ariaLabel = 'Переименовать чат';
    ren.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M11.5 2.5 13.5 4.5 5.5 12.5 3 13l.5-2.5z"/></svg>';
    ren.onclick = async (e) => {
      e.stopPropagation();
      const next = window.prompt('Название чата', chat.title);
      if (!next || !next.trim()) return;
      const updated = await invoke('update_chat_meta', { chatId: chat.id, title: next.trim() });
      const idx = state.data.chats.findIndex((c) => c.id === chat.id);
      if (idx !== -1) state.data.chats[idx] = updated;
      renderSidebar();
      renderTopbar();
    };
    actions.appendChild(ren);

    const del = document.createElement('button');
    del.className = 'btn-icon-sm';
    del.title = 'Удалить';
    del.ariaLabel = 'Удалить чат';
    del.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M3.5 4.5h9M6.5 4.5v-1.5h3v1.5M5 4.5l.5 8h5l.5-8"/></svg>';
    del.onclick = (e) => {
      e.stopPropagation();
      deleteChat(chat.id);
    };
    actions.appendChild(del);

    item.appendChild(actions);
    list.appendChild(item);
  });
}

function renderTopbar() {
  const chat = activeChat();
  el('topbar-chat-title').textContent = chat ? chat.title : 'Новый чат';

  const current = chat?.presetId || '';
  const hasVisibleMsgs = !!chat && chat.messages.some((m) => !m.hidden);
  const moreMenu = el('chat-more-menu');
  if (moreMenu) {
    moreMenu.innerHTML = '';

    const lbl = document.createElement('div');
    lbl.className = 'chat-more-label';
    lbl.textContent = 'Стиль ответа';
    moreMenu.appendChild(lbl);

    const options = [{ id: '', name: 'Обычный стиль' }, ...state.data.presets];
    for (const item of options) {
      const opt = document.createElement('button');
      opt.type = 'button';
      opt.className = 'chat-more-item' + (item.id === current ? ' active' : '');
      opt.setAttribute('role', 'menuitemradio');
      opt.setAttribute('aria-checked', item.id === current ? 'true' : 'false');
      opt.innerHTML = `<span class="truncate">${escapeHtml(item.name)}</span>` +
        (item.id === current
          ? '<svg class="ico preset-check" viewBox="0 0 16 16"><path d="m3.5 8.5 3 3 6-6.5"/></svg>'
          : '');
      opt.onclick = () => selectPresetOption(item.id);
      moreMenu.appendChild(opt);
    }

    const div = document.createElement('div');
    div.className = 'chat-more-divider';
    moreMenu.appendChild(div);

    const expBtn = document.createElement('button');
    expBtn.type = 'button';
    expBtn.className = 'chat-more-item';
    expBtn.disabled = !hasVisibleMsgs;
    expBtn.innerHTML = `
      <span class="chat-more-item-left">
        <svg class="ico" viewBox="0 0 16 16"><path d="M8 2.5v7.5M5 7l3 3 3-3"/><path d="M3 11.5v1.5a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1v-1.5"/></svg>
        <span>Экспорт диалога</span>
      </span>`;
    expBtn.onclick = async () => {
      closePresetMenu();
      if (!chat) return;
      const md = await invoke('export_chat', { chatId: chat.id });
      await navigator.clipboard.writeText(md);
      showBanner('Диалог скопирован в буфер обмена.');
    };
    moreMenu.appendChild(expBtn);
  }

  el('btn-toggle-thinking').setAttribute('aria-pressed', chat?.thinkingEnabled ? 'true' : 'false');
  el('btn-toggle-search').setAttribute('aria-pressed', chat?.searchEnabled ? 'true' : 'false');

  const agentOn = !!chat?.agentEnabled;
  el('btn-toggle-agent').setAttribute('aria-pressed', agentOn ? 'true' : 'false');
  const topShell = el('agent-top-shell');
  if (topShell) {
    topShell.dataset.open = agentOn ? 'true' : 'false';
    topShell.setAttribute('aria-hidden', agentOn ? 'false' : 'true');
  }
  if (!agentOn) closeWorkspaceMenu();
  el('btn-workspace-menu').tabIndex = agentOn ? 0 : -1;
  el('btn-pick-workspace').tabIndex = agentOn ? 0 : -1;
  el('btn-toggle-auto').tabIndex = agentOn ? 0 : -1;
  el('btn-toggle-auto').setAttribute('aria-pressed', chat?.agentAutoApprove ? 'true' : 'false');

  const wsDir = chat?.workspaceDir || '';
  const wsIconEl = el('workspace-icon');
  if (wsDir) {
    if (wsIconEl) {
      wsIconEl.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M2 4.5A1.5 1.5 0 0 1 3.5 3H6l1.5 1.5h5A1.5 1.5 0 0 1 14 6v5.5A1.5 1.5 0 0 1 12.5 13h-9A1.5 1.5 0 0 1 2 11.5z"/></svg>';
    }
    el('workspace-label').textContent = workspaceBasename(wsDir);
    el('btn-workspace-menu').title = `Рабочая папка: ${wsDir}`;
  } else {
    if (wsIconEl) {
      wsIconEl.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><rect x="2" y="2.5" width="12" height="8.5" rx="1.5"/><path d="M5.5 13.5h5M8 11v2.5"/></svg>';
    }
    el('workspace-label').textContent = 'Весь ПК';
    el('btn-workspace-menu').title = 'Область работы агента: Весь ПК';
  }

  el('select-idle').value = String(state.data.idleSleepMinutes ?? 5);
  renderPinsButton();
}

const FOLDER_ICO_SVG = '<svg class="ico" viewBox="0 0 16 16"><path d="M2 4.5A1.5 1.5 0 0 1 3.5 3H6l1.5 1.5h5A1.5 1.5 0 0 1 14 6v5.5A1.5 1.5 0 0 1 12.5 13h-9A1.5 1.5 0 0 1 2 11.5z"/></svg>';
const PC_ICO_SVG = '<svg class="ico" viewBox="0 0 16 16"><rect x="2" y="2.5" width="12" height="8.5" rx="1.5"/><path d="M5.5 13.5h5M8 11v2.5"/></svg>';
const CHECK_ICO_SVG = '<svg class="ico preset-check" viewBox="0 0 16 16"><path d="m3.5 8.5 3 3 6-6.5"/></svg>';

function workspaceBasename(dir) {
  const clean = String(dir || '').replace(/[\\/]+$/, '');
  if (!clean) return 'Весь ПК';
  const parts = clean.split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : clean;
}

function sameWorkspacePath(a, b) {
  const norm = (v) => String(v || '').trim().replace(/[\\/]+$/, '').toLowerCase();
  return norm(a) === norm(b);
}

function rememberWorkspace(dir) {
  const clean = String(dir || '').trim();
  if (!clean) return;
  const list = Array.isArray(state.savedWorkspaces) ? state.savedWorkspaces : [];
  state.savedWorkspaces = [clean, ...list.filter((item) => !sameWorkspacePath(item, clean))].slice(0, 20);
  saveJsonStore(WORKSPACES_KEY, state.savedWorkspaces);
}

async function forgetWorkspace(dir) {
  state.savedWorkspaces = (state.savedWorkspaces || []).filter((item) => !sameWorkspacePath(item, dir));
  saveJsonStore(WORKSPACES_KEY, state.savedWorkspaces);
  const chat = activeChat();
  if (chat && chat.workspaceDir && sameWorkspacePath(chat.workspaceDir, dir)) {
    await setChatWorkspace('');
  } else {
    renderWorkspaceMenu();
  }
}

async function setChatWorkspace(dir) {
  let chat = activeChat();
  if (!chat) chat = await createNewChat();
  if (!chat) return;
  const clean = String(dir || '').trim();
  if (clean) rememberWorkspace(clean);
  const updated = await invoke('update_chat_meta', {
    chatId: chat.id,
    workspaceDir: clean
  });
  const idx = state.data.chats.findIndex((c) => c.id === chat.id);
  if (idx !== -1) state.data.chats[idx] = updated;
  closeWorkspaceMenu();
  renderTopbar();
}

async function pickAndSetWorkspace() {
  try {
    const folder = await invoke('pick_workspace_folder');
    if (!folder) return;
    await setChatWorkspace(folder);
  } catch (err) {
    showBanner(String(err), { error: true });
  }
}

function closeWorkspaceMenu() {
  const menu = el('workspace-menu');
  const trigger = el('btn-workspace-menu');
  if (menu) menu.dataset.open = 'false';
  if (trigger) trigger.setAttribute('aria-expanded', 'false');
}

function renderWorkspaceMenu(filterText = '') {
  const menu = el('workspace-menu');
  if (!menu) return;
  const chat = activeChat();
  const activeWs = chat?.workspaceDir || '';
  if (activeWs) rememberWorkspace(activeWs);

  const q = filterText.trim().toLowerCase();
  const saved = Array.isArray(state.savedWorkspaces) ? state.savedWorkspaces : [];
  const filteredFolders = saved.filter((dir) => {
    if (!q) return true;
    return workspaceBasename(dir).toLowerCase().includes(q) || dir.toLowerCase().includes(q);
  });

  if (!menu.querySelector('.ws-menu-search')) {
    menu.innerHTML = `
      <div class="ws-menu-search-wrap">
        <svg class="ico" viewBox="0 0 16 16"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 14 14"/></svg>
        <input type="text" class="ws-menu-search" placeholder="Поиск папки или области…" value="" />
      </div>
      <div class="ws-menu-list"></div>
      <div class="ws-menu-divider"></div>
      <button type="button" class="ws-menu-item ws-action-pick">
        <span class="workspace-icon"><svg class="ico" viewBox="0 0 16 16"><line x1="8" y1="3.5" x2="8" y2="12.5"/><line x1="3.5" y1="8" x2="12.5" y2="8"/></svg></span>
        <span class="truncate">Выбрать папку…</span>
      </button>`;
    const searchInput = menu.querySelector('.ws-menu-search');
    searchInput.addEventListener('input', (e) => renderWorkspaceMenu(e.target.value));
    searchInput.addEventListener('click', (e) => e.stopPropagation());
    menu.querySelector('.ws-action-pick').onclick = (e) => {
      e.stopPropagation();
      closeWorkspaceMenu();
      pickAndSetWorkspace();
    };
  }

  const listEl = menu.querySelector('.ws-menu-list');
  listEl.innerHTML = '';

  const showAllPc = !q || 'весь пк'.includes(q) || 'pc'.includes(q);
  if (showAllPc) {
    const row = document.createElement('div');
    row.className = 'ws-menu-row';
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'ws-menu-item' + (!activeWs ? ' active' : '');
    btn.innerHTML = `
      <span class="workspace-icon">${PC_ICO_SVG}</span>
      <span class="ws-menu-item-meta">
        <span class="truncate">Весь ПК</span>
        <span class="ws-menu-item-path truncate">Доступ ко всем дискам и папкам</span>
      </span>
      ${!activeWs ? CHECK_ICO_SVG : ''}`;
    btn.onclick = (e) => {
      e.stopPropagation();
      setChatWorkspace('');
    };
    row.appendChild(btn);
    listEl.appendChild(row);
  }

  for (const dir of filteredFolders) {
    const isCurrent = !!activeWs && sameWorkspacePath(activeWs, dir);
    const row = document.createElement('div');
    row.className = 'ws-menu-row';

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'ws-menu-item' + (isCurrent ? ' active' : '');
    btn.title = dir;
    btn.innerHTML = `
      <span class="workspace-icon">${FOLDER_ICO_SVG}</span>
      <span class="ws-menu-item-meta">
        <span class="truncate">${escapeHtml(workspaceBasename(dir))}</span>
        <span class="ws-menu-item-path truncate">${escapeHtml(dir)}</span>
      </span>
      ${isCurrent ? CHECK_ICO_SVG : ''}`;
    btn.onclick = (e) => {
      e.stopPropagation();
      setChatWorkspace(dir);
    };

    const rm = document.createElement('button');
    rm.type = 'button';
    rm.className = 'ws-menu-remove';
    rm.title = 'Убрать из списка';
    rm.ariaLabel = 'Убрать папку из списка';
    rm.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><line x1="4.5" y1="4.5" x2="11.5" y2="11.5"/><line x1="11.5" y1="4.5" x2="4.5" y2="11.5"/></svg>';
    rm.onclick = (e) => {
      e.stopPropagation();
      forgetWorkspace(dir);
    };

    row.append(btn, rm);
    listEl.appendChild(row);
  }

  if (!showAllPc && !filteredFolders.length) {
    const empty = document.createElement('div');
    empty.className = 'ws-menu-item-path';
    empty.style.padding = '6px 8px';
    empty.textContent = 'Ничего не найдено';
    listEl.appendChild(empty);
  }
}

async function selectPresetOption(val) {
  closePresetMenu();
  let chat = activeChat();
  if (!chat) chat = await createNewChat();
  if (!chat) return;
  const updated = await invoke('update_chat_meta', {
    chatId: chat.id,
    presetId: val || null,
    clearPreset: !val
  });
  const idx = state.data.chats.findIndex((c) => c.id === chat.id);
  if (idx !== -1) state.data.chats[idx] = updated;
  renderTopbar();
}

function closePresetMenu() {
  const menu = el('chat-more-menu');
  const trigger = el('btn-chat-menu');
  if (menu) menu.dataset.open = 'false';
  if (trigger) trigger.setAttribute('aria-expanded', 'false');
}

function renderComposerChips() {
  // Preset and mode toggles already remain visible in topbar and composer footer.
}

function togglePin(chatId, msgId) {
  const list = state.pins[chatId] || [];
  const idx = list.indexOf(msgId);
  if (idx === -1) list.push(msgId);
  else list.splice(idx, 1);
  state.pins[chatId] = list;
  saveJsonStore(PINS_KEY, state.pins);
  state.pinCursor = 0;
  renderMessages();
  renderTopbar();
}

/**
 * Кнопка в шапке: показывает, есть ли закреплённые сообщения, и позволяет
 * быстро к ним перейти.
 */
function renderPinsButton() {
  const btn = el('btn-pins');
  if (!btn) return;
  const chat = activeChat();
  const ids = chat ? (state.pins[chat.id] || []) : [];
  const counter = el('pins-count');
  if (!ids.length) {
    btn.hidden = true;
    if (counter) counter.textContent = '';
    return;
  }
  btn.hidden = false;
  if (counter) counter.textContent = String(ids.length);
  btn.title = ids.length > 1
    ? `Закреплено сообщений: ${ids.length}. Нажмите, чтобы перейти`
    : 'Перейти к закреплённому сообщению';
}

/**
 * Быстрая плавная прокрутка к элементу внутри контейнера сообщений.
 * Собственная анимация вместо `scrollIntoView`: она заметно шустрее и
 * одинаково работает во всех браузерных движках.
 */
function fastScrollTo(container, targetTop, duration = 260) {
  if (!container) return;
  const start = container.scrollTop;
  const delta = targetTop - start;
  if (Math.abs(delta) < 2) return;
  const startedAt = performance.now();
  const step = (now) => {
    const t = Math.min(1, (now - startedAt) / duration);
    const eased = 1 - Math.pow(1 - t, 3);
    container.scrollTop = start + delta * eased;
    if (t < 1) requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
}

/**
 * Переход к закреплённому сообщению. Если закреплено несколько — перебор
 * по кругу: каждое нажатие перекидывает к следующему.
 */
function jumpToNextPin() {
  const chat = activeChat();
  if (!chat) return;
  const ids = (state.pins[chat.id] || []).filter((id) =>
    (chat.messages || []).some((m) => m.id === id)
  );
  if (!ids.length) return;

  if (state.pinCursorChat !== chat.id) {
    state.pinCursorChat = chat.id;
    state.pinCursor = 0;
  }
  const cursor = Number(state.pinCursor || 0) % ids.length;
  const targetId = ids[cursor];
  state.pinCursor = (cursor + 1) % ids.length;

  const container = el('messages');
  const node = Array.from(document.querySelectorAll('.msg-row.assistant')).find((row) =>
    String(row.dataset.msgIds || '').split(',').includes(targetId)
  );
  if (!node || !container) return;

  const cRect = container.getBoundingClientRect();
  const nRect = node.getBoundingClientRect();
  const target = container.scrollTop + (nRect.top - cRect.top) -
    Math.max(0, (container.clientHeight - nRect.height) / 2);
  fastScrollTo(container, target);

  node.classList.remove('is-pin-flash');
  // Перезапуск анимации подсветки.
  void node.offsetWidth;
  node.classList.add('is-pin-flash');
  setTimeout(() => node.classList.remove('is-pin-flash'), 1500);
}

function setFeedback(msgId, vote, reason = '') {
  if (!vote) {
    delete state.feedback[msgId];
  } else {
    state.feedback[msgId] = { vote, reason, applied: false };
  }
  saveJsonStore(FEEDBACK_KEY, state.feedback);
  renderMessages();
}

/**
 * Оценка ответа превращается в подсказку для следующего запроса:
 * «не по теме» → отвечать строго по теме, «слишком длинно» → короче и т.д.
 */
const FEEDBACK_REASON_HINTS = {
  'Неточно': 'пользователь отметил прошлый ответ как неточный — перепроверь факты, расчёты и не выдумывай детали.',
  'Не по теме': 'пользователь отметил прошлый ответ как не по теме — отвечай строго на заданный вопрос, без отступлений.',
  'Неполный ответ': 'пользователь отметил прошлый ответ как неполный — раскрой все стороны и дай законченный ответ.',
  'Слишком длинно': 'пользователь отметил прошлый ответ как слишком длинный — сократи ответ, оставив только суть.'
};

function feedbackInstruction(vote, reason) {
  if (vote === 'up') {
    return '[Оценка прошлого ответа] Пользователь отметил его как хороший — сохрани тот же стиль, полноту и точность.';
  }
  const extra = reason && FEEDBACK_REASON_HINTS[reason]
    ? FEEDBACK_REASON_HINTS[reason]
    : 'пользователь отметил его как неудовлетворительный — дай более точный, полный и по делу ответ.';
  return `[Оценка прошлого ответа] ${extra}`;
}

/**
 * Подсказка по последней неиспользованной оценке в чате.
 * Оценка действует ровно на один следующий запрос.
 */
function feedbackHintForChat(chat) {
  if (!chat || !Array.isArray(chat.messages)) return '';
  for (let i = chat.messages.length - 1; i >= 0; i--) {
    const msg = chat.messages[i];
    if (!msg || msg.role !== 'assistant') continue;
    const fb = state.feedback[msg.id];
    if (!fb || fb.applied) continue;
    return { hint: feedbackInstruction(fb.vote, fb.reason), msgId: msg.id };
  }
  return '';
}

/** Помечает оценку как использованную: она уже повлияла на запрос. */
function markFeedbackApplied(msgId) {
  const fb = state.feedback[msgId];
  if (!fb) return;
  state.feedback[msgId] = { ...fb, applied: true };
  saveJsonStore(FEEDBACK_KEY, state.feedback);
}

const TOOL_ICONS = {
  shell: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M4.5 6.5 7 8.5 4.5 10.5"/><path d="M8.5 10.5h3"/></svg>',
  grep: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 14 14"/></svg>',
  edit: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M11.5 2.5 13.5 4.5 5.5 12.5H3.5v-2l8-8z"/></svg>',
  write: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M11.5 2.5 13.5 4.5 5.5 12.5H3.5v-2l8-8z"/></svg>',
  read: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M3 2.5h7l3 3v8H3z"/><path d="M10 2.5v3h3"/><path d="M5.5 8.5h5"/><path d="M5.5 11h3.5"/></svg>',
  list: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2 4.5A1.5 1.5 0 0 1 3.5 3H6l1.5 1.5h5A1.5 1.5 0 0 1 14 6v5.5A1.5 1.5 0 0 1 12.5 13h-9A1.5 1.5 0 0 1 2 11.5z"/></svg>',
  glob: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="M2 4.5A1.5 1.5 0 0 1 3.5 3H6l1.5 1.5h5A1.5 1.5 0 0 1 14 6v5.5A1.5 1.5 0 0 1 12.5 13h-9A1.5 1.5 0 0 1 2 11.5z"/></svg>',
  default: '<svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.5"/><path d="M8 5.5V8l1.5 1.5"/></svg>'
};

const CHEVRON_SVG = '<svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M6 4l4 4-4 4"/></svg>';
const TOOL_COPY_SVG = '<svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="5" width="8.5" height="8.5" rx="1.6"/><path d="M11 5V3.5A1.5 1.5 0 0 0 9.5 2h-6A1.5 1.5 0 0 0 2 3.5v6A1.5 1.5 0 0 0 3.5 11H5"/></svg>';
const TOOL_CHECK_SVG = '<svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.5l3 3 6-7"/></svg>';

function isMutatingTool(name) {
  return new Set([
    'write', 'write_file', 'create_file',
    'edit', 'edit_file',
    'shell', 'bash', 'sh', 'powershell', 'cmd', 'exec', 'terminal'
  ]).has(String(name || '').toLowerCase());
}

function describeToolCall(name, args) {
  const a = args && typeof args === 'object' ? args : {};
  const t = String(name || '').toLowerCase();
  if (t === 'read' || t === 'read_file' || t === 'view_file') return a.path ? `Чтение ${a.path}` : 'Чтение файла';
  if (t === 'write' || t === 'write_file' || t === 'create_file') return a.path ? `Запись ${a.path}` : 'Запись файла';
  if (t === 'edit' || t === 'edit_file') return a.path ? `Правка ${a.path}` : 'Правка файла';
  if (t === 'memory' || t === 'remember' || t === 'recall') return a.fact ? `Память: ${a.fact}` : 'Чтение памяти';
  if (t === 'question' || t === 'ask') return a.question || 'Вопрос пользователю';
  if (t === 'subagent' || t === 'spawn_subagent' || t === 'delegate') {
    if (Array.isArray(a.tasks) && a.tasks.length) return `Субагенты (${a.tasks.length})`;
    return a.title ? `Субагент: ${a.title}` : 'Запуск субагента';
  }
  if (t === 'shell' || t === 'bash' || t === 'sh' || t === 'powershell' || t === 'cmd' || t === 'exec' || t === 'terminal') {
    const cmd = a.command || a.cmd || a.code || '';
    return cmd ? `Команда: ${cmd}` : 'Выполнение команды';
  }
  return name || 'Инструмент';
}

/**
 * Разбирает все вызовы инструментов из fenced-блоков ```json:tool или ```json.
 * DSML-разметка разбирается отдельно (см. extractToolCalls).
 */
function extractMarkdownToolCalls(text) {
  const candidates = [];
  for (const m of text.matchAll(/```json(?::tool)?\s*([\s\S]*?)```/gi)) {
    candidates.push(m[1]);
  }
  const out = [];
  for (const cand of candidates) {
    try {
      const parsed = JSON.parse(cand.trim());
      if (parsed && typeof parsed === 'object' && typeof parsed.tool === 'string' && ALLOWED_AGENT_TOOLS.has(parsed.tool.trim())) {
        const { tool, args, ...rest } = parsed;
        const nestedArgs = args && typeof args === 'object' && !Array.isArray(args) ? args : {};
        out.push({
          tool: tool.trim(),
          args: { ...rest, ...nestedArgs }
        });
      }
    } catch { /* ignore invalid JSON candidate */ }
  }
  return out;
}

/**
 * Все вызовы инструментов из ответа модели.
 *
 * Поддерживает пакетные вызовы как через DSML, так и через несколько ```json:tool.
 */
function extractToolCalls(raw) {
  const text = String(raw || '');
  if (window.DeepUpgradeDsml?.parseToolCalls) {
    const dsmlCalls = window.DeepUpgradeDsml.parseToolCalls(text, ALLOWED_AGENT_TOOLS);
    if (dsmlCalls.calls.length) return dsmlCalls.calls;
  }
  return extractMarkdownToolCalls(text);
}

/** Первый вызов инструмента (совместимость с прежним API). */
function extractToolCall(raw) {
  const calls = extractToolCalls(raw);
  return calls.length ? calls[0] : null;
}

/**
 * В ответе была DSML-разметка, но вызов из неё распознать не удалось.
 * Такой ответ нельзя молча показывать как «пустой успешный».
 */
function hasUnparsedDsml(raw) {
  const text = String(raw || '');
  if (!window.DeepUpgradeDsml?.parseToolCalls) return false;
  const parsed = window.DeepUpgradeDsml.parseToolCalls(text, ALLOWED_AGENT_TOOLS);
  return parsed.hasMarkup && !parsed.calls.length;
}

function buildToolGroupNode(toolEvents, settled = false) {
  const group = document.createElement('details');
  group.className = 'cg-tools-group';
  group.open = true;

  const summary = document.createElement('summary');
  summary.innerHTML = `<span>Инструменты (${toolEvents.length})</span>`;

  const listEl = document.createElement('div');
  listEl.className = 'cg-tools-list';

  toolEvents.forEach((ev, idx) => {
    const row = document.createElement('div');
    const isLast = idx === toolEvents.length - 1;
    row.className = 'cg-tool-inline' + (settled || !isLast ? ' is-settled' : '');
    row.dataset.phase = ev.phase || 'done';
    row.dataset.ok = ev.ok === false ? 'false' : 'true';
    row.dataset.open = 'false';

    const head = document.createElement('div');
    head.className = 'cg-tool-inline__row';

    const icon = document.createElement('span');
    icon.className = 'cg-tool-inline__icon';
    icon.innerHTML = TOOL_ICONS[ev.kind] || TOOL_ICONS[ev.tool] || TOOL_ICONS.default;

    const text = document.createElement('span');
    text.className = 'cg-tool-inline__text';

    const title = document.createElement('span');
    title.className = 'cg-tool-inline__title';
    title.textContent = ev.title || ev.tool || 'Инструмент';
    text.appendChild(title);

    if (ev.summary) {
      const sum = document.createElement('span');
      sum.className = 'cg-tool-inline__summary';
      sum.textContent = ev.summary;
      text.appendChild(sum);
    }
    if (ev.range) {
      const rng = document.createElement('span');
      rng.className = 'cg-stat-range';
      rng.textContent = ev.range;
      text.appendChild(rng);
    }
    if (Number(ev.adds) > 0) {
      const adds = document.createElement('span');
      adds.className = 'cg-stat-add';
      adds.textContent = `+${ev.adds}`;
      text.appendChild(adds);
    }
    if (Number(ev.dels) > 0) {
      const dels = document.createElement('span');
      dels.className = 'cg-stat-del';
      dels.textContent = `-${ev.dels}`;
      text.appendChild(dels);
    }

    const chev = document.createElement('span');
    chev.className = 'cg-tool-inline__chev';
    chev.innerHTML = CHEVRON_SVG;

    head.append(icon, text, chev);

    const details = document.createElement('div');
    details.className = 'cg-tool-inline__details';

    const detailsInner = document.createElement('div');
    detailsInner.className = 'cg-tool-inline__details-inner';

    const preText = ev.detail || ev.summary || '';
    if (preText) {
      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'cg-tool-inline__copy';
      copyBtn.title = 'Копировать вывод';
      copyBtn.ariaLabel = 'Копировать вывод инструмента';
      copyBtn.innerHTML = TOOL_COPY_SVG;
      copyBtn.onclick = (e) => {
        e.stopPropagation();
        navigator.clipboard?.writeText(preText).then(() => {
          copyBtn.innerHTML = TOOL_CHECK_SVG;
          setTimeout(() => { copyBtn.innerHTML = TOOL_COPY_SVG; }, 1200);
        }).catch(() => {});
      };

      const pre = document.createElement('pre');
      pre.className = 'cg-tool-inline__pre';
      if (ev.kind === 'edit' || ev.kind === 'write') {
        for (const line of preText.split(/\r?\n/)) {
          const span = document.createElement('span');
          if (/^\+[^+]/.test(line)) span.className = 'cg-diff-add';
          else if (/^-[^-]/.test(line)) span.className = 'cg-diff-del';
          span.textContent = line + '\n';
          pre.appendChild(span);
        }
      } else {
        pre.textContent = preText;
      }

      detailsInner.append(copyBtn, pre);
    }

    details.appendChild(detailsInner);
    head.onclick = () => {
      if (!preText) return;
      row.dataset.open = row.dataset.open === 'true' ? 'false' : 'true';
    };

    row.append(head, details);
    listEl.appendChild(row);
  });

  group.append(summary, listEl);
  return group;
}

function buildConfirmBarNode() {
  const bar = document.createElement('div');
  bar.className = 'agent-confirm-bar';

  const label = document.createElement('div');
  label.className = 'agent-confirm-text';
  label.textContent = state.pendingApproval.label;
  label.title = state.pendingApproval.label;

  const actions = document.createElement('div');
  actions.className = 'agent-confirm-actions';

  const btnOnce = document.createElement('button');
  btnOnce.type = 'button';
  btnOnce.className = 'btn-primary';
  btnOnce.textContent = 'Разрешить';
  btnOnce.onclick = () => state.pendingApproval?.resolve('once');

  const btnAlways = document.createElement('button');
  btnAlways.type = 'button';
  btnAlways.className = 'btn-secondary';
  btnAlways.textContent = 'Всегда в чате';
  btnAlways.onclick = () => state.pendingApproval?.resolve('always');

  const btnDeny = document.createElement('button');
  btnDeny.type = 'button';
  btnDeny.className = 'btn-secondary';
  btnDeny.textContent = 'Отклонить';
  btnDeny.onclick = () => state.pendingApproval?.resolve('deny');

  actions.append(btnOnce, btnAlways, btnDeny);
  bar.append(label, actions);
  return bar;
}

function buildStreamingLiveBlock() {
  const live = document.createElement('div');
  live.id = 'streaming-message-node';
  live.className = 'streaming-live-body';

  const details = document.createElement('details');
  details.className = 'thinking-block' + (state.streamShownThinking.trim() ? '' : ' hidden');
  details.open = !!state.streamShownThinking.trim() && !state.thinkingAutoClosed;
  const isThinkingActive = state.streamShownThinking.trim() && !stripToolBlocks(state.streamShownContent, true);

  const summary = document.createElement('summary');
  summary.innerHTML = `
    <svg class="ico thinking-ico" viewBox="0 0 16 16"><circle cx="8" cy="8" r="5"/><path d="M8 5v3l2 1.5"/></svg>
    <span class="thinking-label">${isThinkingActive ? 'Модель размышляет…' : `Размышления · ${state.streamShownThinking.length} симв.`}</span>`;
  const body = document.createElement('div');
  body.className = 'thinking-body';
  body.textContent = state.streamShownThinking;
  details.append(summary, body);

  const md = document.createElement('div');
  const initialHtml = renderMarkdown(state.streamShownContent, true) + '<span class="stream-caret"></span>';
  md.className = 'markdown-body';
  md.dataset.lastHtml = initialHtml;
  md.innerHTML = initialHtml;

  live.append(details, md);
  return live;
}

function buildAssistantTurnNode(msgs, chat, options = {}) {
  const { attachStreaming = false, settled = false } = options;
  const row = document.createElement('div');
  row.className = 'msg-row assistant' + (settled ? ' is-settled' : '');

  const primaryMsg = msgs.find((m) => stripToolBlocks(m.content || '', false)) || msgs[msgs.length - 1] || null;
  const primaryId = primaryMsg?.id || 'assistant-turn';
  const isPinned = chat && msgs.some((m) => (state.pins[chat.id] || []).includes(m.id));
  // Id всех сообщений хода: по ним работает переход к закреплённому.
  row.dataset.msgIds = msgs.map((m) => m.id).filter(Boolean).join(',');

  const roleTag = document.createElement('div');
  roleTag.className = 'msg-role-tag';
  roleTag.textContent = 'DeepUpgrade';
  if (isPinned) {
    const pinBadge = document.createElement('span');
    pinBadge.className = 'msg-pin-badge';
    pinBadge.textContent = 'Закреплено';
    roleTag.appendChild(pinBadge);
  }
  row.appendChild(roleTag);

  const wrap = document.createElement('div');
  wrap.className = 'msg-assistant';

  let bufferedTools = [];
  const flushTools = (isTrailing) => {
    if (!bufferedTools.length) return;
    wrap.appendChild(buildToolGroupNode(bufferedTools, settled && !isTrailing));
    bufferedTools.length = 0;
  };

  let allCleanText = [];
  msgs.forEach((m, idx) => {
    const thinking = (m.thinking || '').trim();
    const cleanText = stripToolBlocks(m.content || '', false);
    const evs = Array.isArray(m.toolEvents) ? m.toolEvents : [];
    if (thinking) {
      flushTools(false);
      const details = document.createElement('details');
      details.className = 'thinking-block';
      const summary = document.createElement('summary');
      summary.innerHTML = `
        <svg class="ico thinking-ico" viewBox="0 0 16 16"><circle cx="8" cy="8" r="5"/><path d="M8 5v3l2 1.5"/></svg>
        <span class="thinking-label">Размышления · ${thinking.length} симв.</span>`;
      const body = document.createElement('div');
      body.className = 'thinking-body';
      body.textContent = thinking;
      details.append(summary, body);
      wrap.appendChild(details);
    }
    if (cleanText) {
      flushTools(false);
      const md = document.createElement('div');
      md.className = 'markdown-body';
      md.innerHTML = renderMarkdown(cleanText, false);
      wrap.appendChild(md);
      allCleanText.push(cleanText);
    }
    if (evs.length) {
      bufferedTools.push(...evs);
    }
    if (idx === msgs.length - 1) {
      flushTools(true);
    }
  });
  flushTools(true);

  if (state.pendingApproval && msgs.some((m) => m.id === state.pendingApproval.messageId)) {
    wrap.appendChild(buildConfirmBarNode());
  }

  if (state.pendingQuestion && msgs.some((m) => m.id === state.pendingQuestion.messageId)) {
    wrap.appendChild(buildQuestionCardNode());
  }

  if (attachStreaming) {
    wrap.appendChild(buildStreamingLiveBlock());
  }

  const combinedText = allCleanText.join('\n\n').trim();
  if (!attachStreaming && combinedText && primaryMsg) {
    const foot = document.createElement('div');
    foot.className = 'msg-foot';

    const fb = state.feedback[primaryId] || null;
    const actions = document.createElement('div');
    actions.className = 'msg-actions' + (fb ? ' has-feedback' : '');

    const copyBtn = document.createElement('button');
    copyBtn.className = 'msg-action-btn msg-action-icon';
    copyBtn.title = 'Копировать ответ';
    copyBtn.ariaLabel = 'Копировать ответ';
    copyBtn.innerHTML = TOOL_COPY_SVG;
    copyBtn.onclick = async () => {
      await navigator.clipboard.writeText(combinedText);
      copyBtn.innerHTML = TOOL_CHECK_SVG;
      setTimeout(() => { copyBtn.innerHTML = TOOL_COPY_SVG; }, 1200);
    };
    actions.appendChild(copyBtn);

    if (chat) {
      const firstIdIdx = chat.messages.findIndex((m) => m.id === msgs[0]?.id);
      if (firstIdIdx > 0) {
        const prevUser = [...chat.messages.slice(0, firstIdIdx)].reverse().find((m) => m.role === 'user');
        if (prevUser) {
          const retryBtn = document.createElement('button');
          retryBtn.className = 'msg-action-btn msg-action-icon';
          retryBtn.title = 'Перегенерировать ответ';
          retryBtn.ariaLabel = 'Перегенерировать ответ';
          retryBtn.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M3 7.5a5 5 0 0 1 8.8-3.2L13 5.5"/><path d="M13 2.5v3h-3"/><path d="M13 8.5a5 5 0 0 1-8.8 3.2L3 10.5"/></svg>';
          retryBtn.onclick = () => regenerateMessage(primaryId);
          actions.appendChild(retryBtn);
        }
      }

      const pinBtn = document.createElement('button');
      pinBtn.className = 'msg-action-btn msg-action-icon' + (isPinned ? ' active' : '');
      pinBtn.title = isPinned ? 'Открепить' : 'Закрепить';
      pinBtn.ariaLabel = isPinned ? 'Открепить' : 'Закрепить';
      pinBtn.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="m9.5 2.5 4 4-1.5 1.5-1-.3-2.5 2.5.4 2-1.2 1.2-2.2-2.2-2.5 2.5-.5-.5 2.5-2.5-2.2-2.2 1.2-1.2 2 .4 2.5-2.5-.3-1z"/></svg>';
      pinBtn.onclick = () => togglePin(chat.id, primaryId);
      actions.appendChild(pinBtn);
    }

    const firstArt = extractFirstArtifact(combinedText);
    if (firstArt) {
      const artBtn = document.createElement('button');
      artBtn.className = 'msg-action-btn msg-action-icon';
      artBtn.title = 'Открыть в панели артефакта';
      artBtn.ariaLabel = 'Открыть в панели артефакта';
      artBtn.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><rect x="2.5" y="3" width="11" height="10" rx="1.6"/><line x1="9.5" y1="3" x2="9.5" y2="13"/></svg>';
      artBtn.onclick = () => openArtifactPanel(chat?.title || 'Артефакт', firstArt.lang, firstArt.code);
      actions.appendChild(artBtn);
    }

    const upBtn = document.createElement('button');
    upBtn.className = 'msg-action-btn' + (fb?.vote === 'up' ? ' active' : '');
    upBtn.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M5.5 7.5 8 2.5a1.2 1.2 0 0 1 2 1v3h2.8a1.2 1.2 0 0 1 1.2 1.4l-.8 4.4a1.2 1.2 0 0 1-1.2 1H5.5zm0 0H3v6h2.5"/></svg>';
    upBtn.title = 'Хороший ответ';
    upBtn.ariaLabel = 'Хороший ответ';
    upBtn.onclick = () => setFeedback(primaryId, fb?.vote === 'up' ? null : 'up');
    actions.appendChild(upBtn);

    const downBtn = document.createElement('button');
    downBtn.className = 'msg-action-btn' + (fb?.vote === 'down' ? ' active' : '');
    downBtn.innerHTML = '<svg class="ico" viewBox="0 0 16 16"><path d="M5.5 8.5 8 13.5a1.2 1.2 0 0 0 2-1v-3h2.8a1.2 1.2 0 0 0 1.2-1.4l-.8-4.4a1.2 1.2 0 0 0-1.2-1H5.5zm0 0H3v-6h2.5"/></svg>';
    downBtn.title = 'Есть проблема с ответом';
    downBtn.ariaLabel = 'Есть проблема с ответом';
    downBtn.onclick = () => setFeedback(primaryId, fb?.vote === 'down' ? null : 'down');
    actions.appendChild(downBtn);

    foot.appendChild(actions);

    const trust = document.createElement('span');
    trust.className = 'msg-trust-note';
    trust.textContent = 'Ответ ИИ';
    foot.appendChild(trust);

    wrap.appendChild(foot);

    if (fb?.vote === 'down' && !fb.reason) {
      const tray = document.createElement('div');
      tray.className = 'feedback-tray';
      tray.innerHTML = '<span class="list-card-sub">Что не так?</span>';
      for (const reason of ['Неточно', 'Не по теме', 'Неполный ответ', 'Слишком длинно']) {
        const pill = document.createElement('button');
        pill.className = 'feedback-pill';
        pill.textContent = reason;
        pill.onclick = () => setFeedback(primaryId, 'down', reason);
        tray.appendChild(pill);
      }
      wrap.appendChild(tray);
    }
  }

  row.appendChild(wrap);
  return row;
}

function buildMessageNode(msg, msgIndex, chat, streaming = false) {
  if (msg.role === 'user') {
    const row = document.createElement('div');
    row.className = 'msg-row user' + (msg.settled ? ' is-settled' : '');
    row.dataset.msgIds = msg.id || '';
    const roleTag = document.createElement('div');
    roleTag.className = 'msg-role-tag';
    roleTag.textContent = 'Вы';
    row.appendChild(roleTag);
    const bubble = document.createElement('div');
    bubble.className = 'msg-user-bubble';
    bubble.textContent = msg.content || '';
    row.appendChild(bubble);
    return row;
  }
  return buildAssistantTurnNode([msg], chat, { attachStreaming: streaming, settled: !!msg.settled });
}

function buildQuestionCardNode() {
  const q = state.pendingQuestion;
  const card = document.createElement('div');
  card.className = 'question-card';

  const title = document.createElement('div');
  title.className = 'question-card-title';
  title.textContent = q.question || 'Выберите вариант';
  card.appendChild(title);

  if (Array.isArray(q.options) && q.options.length > 0) {
    const opts = document.createElement('div');
    opts.className = 'question-options';
    for (const opt of q.options) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'question-opt-btn';
      btn.textContent = String(opt);
      btn.onclick = () => q.resolve(String(opt));
      opts.appendChild(btn);
    }
    card.appendChild(opts);
  }

  const customRow = document.createElement('div');
  customRow.className = 'question-custom-row';
  const input = document.createElement('input');
  input.type = 'text';
  input.className = 'question-custom-input';
  input.placeholder = 'Или введите свой вариант…';
  const sendBtn = document.createElement('button');
  sendBtn.type = 'button';
  sendBtn.className = 'btn-primary';
  sendBtn.textContent = 'Ответить';
  const submitCustom = () => {
    const val = input.value.trim();
    if (val) q.resolve(val);
  };
  sendBtn.onclick = submitCustom;
  input.onkeydown = (e) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      submitCustom();
    }
  };
  customRow.append(input, sendBtn);
  card.appendChild(customRow);
  return card;
}

function renderMessages() {
  const container = el('messages');
  const canvas = el('chat-canvas');
  const composerWrap = document.querySelector('.composer-wrap');
  const wasEmpty = !!canvas && canvas.classList.contains('is-empty');
  const firstRect = composerWrap ? composerWrap.getBoundingClientRect() : null;

  const chat = activeChat();
  const visibleMessages = chat ? chat.messages.filter((m) => !m.hidden) : [];
  const isGenerating = !!chat && state.streamingChatId === chat.id && state.streamPhase === 'generating';
  const isEmpty = !chat || (!visibleMessages.length && !isGenerating);
  if (canvas) canvas.classList.toggle('is-empty', isEmpty);
  if (isEmpty) {
    const isFresh = !!chat && chat.id === state.justCreatedChatId;
    if (isFresh) state.justCreatedChatId = null;
    container.dataset.renderedChatId = '';
    container.dataset.renderedTurns = '0';
    const acc = activeAccount();
    container.innerHTML = `
      <div class="empty-state${isFresh ? ' is-fresh' : ''}">
        <div class="empty-title">Чем помочь?</div>
        <div class="empty-sub">
          ${acc ? 'Выберите сценарий или напишите запрос ниже.' : 'Выберите или подключите аккаунт внизу слева.'}
        </div>
        <div class="starter-pills">
          ${STARTER_PROMPTS.map((s, idx) => `<button class="starter-pill" data-starter="${idx}">${escapeHtml(s.label)}</button>`).join('')}
        </div>
      </div>`;
    if (asciiDraw) asciiDraw();
    if (!wasEmpty && isFresh && composerWrap && firstRect) {
      const lastRect = composerWrap.getBoundingClientRect();
      const dy = firstRect.top - lastRect.top;
      if (Math.abs(dy) > 4) {
        composerWrap.style.transition = 'none';
        composerWrap.style.transform = `translateY(${dy}px)`;
        void composerWrap.offsetHeight;
        composerWrap.style.transition = 'transform 420ms var(--ease-ui)';
        composerWrap.style.transform = 'translateY(0)';
        clearTimeout(composerWrap._flipTimer);
        composerWrap._flipTimer = setTimeout(() => {
          composerWrap.style.transition = '';
          composerWrap.style.transform = '';
        }, 440);
      }
    }
    return;
  }

  const turns = [];
  for (const msg of visibleMessages) {
    if (msg.role === 'user') {
      turns.push({ role: 'user', msg });
    } else {
      const prev = turns[turns.length - 1];
      if (prev && prev.role === 'assistant') {
        prev.msgs.push(msg);
      } else {
        turns.push({ role: 'assistant', msgs: [msg] });
      }
    }
  }

  if (isGenerating) {
    const lastTurn = turns[turns.length - 1];
    if (lastTurn && lastTurn.role === 'assistant') {
      lastTurn.attachStreaming = true;
    } else {
      turns.push({ role: 'assistant', msgs: [], attachStreaming: true });
    }
  }

  const sameChat = container.dataset.renderedChatId === chat.id;
  const prevTurnCount = Number(container.dataset.renderedTurns || 0);
  const prevNearBottom = !sameChat || (container.scrollHeight - container.scrollTop - container.clientHeight < 140);
  const prevScrollTop = container.scrollTop;

  container.innerHTML = '';
  turns.forEach((turn, idx) => {
    const settled = sameChat && idx < prevTurnCount;
    if (turn.role === 'user') {
      container.appendChild(buildMessageNode({ ...turn.msg, settled }, idx, chat, false));
    } else {
      container.appendChild(buildAssistantTurnNode(turn.msgs, chat, {
        attachStreaming: !!turn.attachStreaming,
        settled
      }));
    }
  });

  container.dataset.renderedChatId = chat.id;
  container.dataset.renderedTurns = String(turns.length);
  renderPinsButton();
  if (prevNearBottom) {
    container.scrollTop = container.scrollHeight;
  } else {
    container.scrollTop = prevScrollTop;
  }
  if (asciiDraw) asciiDraw();

  if (wasEmpty && !isEmpty && composerWrap && firstRect) {
    const lastRect = composerWrap.getBoundingClientRect();
    const dy = firstRect.top - lastRect.top;
    if (Math.abs(dy) > 4) {
      composerWrap.style.transition = 'none';
      composerWrap.style.transform = `translateY(${dy}px)`;
      void composerWrap.offsetHeight;
      composerWrap.style.transition = 'transform 460ms var(--ease-ui)';
      composerWrap.style.transform = 'translateY(0)';
      clearTimeout(composerWrap._flipTimer);
      composerWrap._flipTimer = setTimeout(() => {
        composerWrap.style.transition = '';
        composerWrap.style.transform = '';
      }, 480);
    }
  }
}

function patchStreamingNode() {
  const node = document.getElementById('streaming-message-node');
  if (!node) {
    renderMessages();
    return;
  }
  const container = el('messages');
  const nearBottom = container.scrollHeight - container.scrollTop - container.clientHeight < 140;

  const details = node.querySelector('.thinking-block');
  const thinkBody = node.querySelector('.thinking-body');
  const label = node.querySelector('.thinking-label');

  if (details && thinkBody) {
    if (state.streamShownThinking.trim()) {
      details.classList.remove('hidden');
      if (thinkBody.textContent !== state.streamShownThinking) {
        thinkBody.textContent = state.streamShownThinking;
      }
      const thinkingOnly = !stripToolBlocks(state.streamShownContent, true);
      if (thinkingOnly) {
        details.open = true;
      } else if (!state.thinkingAutoClosed) {
        details.open = false;
        state.thinkingAutoClosed = true;
      }
      if (label) {
        label.textContent = thinkingOnly
          ? 'Модель размышляет…'
          : `Размышления · ${state.streamShownThinking.length} симв.`;
      }
    } else {
      details.classList.add('hidden');
    }
  }

  const md = node.querySelector('.markdown-body');
  if (md) {
    const nextHtml = renderMarkdown(state.streamShownContent, true) + '<span class="stream-caret"></span>';
    if (md.dataset.lastHtml !== nextHtml) {
      md.dataset.lastHtml = nextHtml;
      md.innerHTML = nextHtml;
      if (nearBottom) container.scrollTop = container.scrollHeight;
    }
  } else if (nearBottom) {
    container.scrollTop = container.scrollHeight;
  }
}

let streamLoopRunning = false;
let streamHoldbackUntil = 0;
function stepStreamAnimation() {
  if (!state.streamingChatId) {
    streamLoopRunning = false;
    streamHoldbackUntil = 0;
    return;
  }
  let changed = false;

  const thinkRem = state.streamTargetThinking.length - state.streamShownThinking.length;
  if (thinkRem > 0) {
    const take = Math.max(2, Math.ceil(thinkRem / 7));
    state.streamShownThinking = state.streamTargetThinking.slice(0, state.streamShownThinking.length + take);
    changed = true;
  }

  const contentRem = state.streamTargetContent.length - state.streamShownContent.length;
  if (contentRem > 0) {
    const now = performance.now();
    const tailPending = state.streamTargetContent.slice(state.streamShownContent.length);
    const hasAmbiguousFenceHead =
      contentRem < 18 &&
      /(?:^|\n)`{1,3}(?:j(?:s(?:o(?:n(?::(?:t(?:o(?:o(?:l)?)?)?)?)?)?)?)?)?$/i.test(state.streamTargetContent);

    if (hasAmbiguousFenceHead && streamHoldbackUntil === 0) {
      streamHoldbackUntil = now + 70;
    }
    if (!hasAmbiguousFenceHead || now >= streamHoldbackUntil || tailPending.includes('\n')) {
      streamHoldbackUntil = 0;
      const take = Math.max(2, Math.ceil(contentRem / 6));
      state.streamShownContent = state.streamTargetContent.slice(0, state.streamShownContent.length + take);
      changed = true;
    }
  }

  if (changed) patchStreamingNode();

  if (
    state.streamShownThinking.length < state.streamTargetThinking.length ||
    state.streamShownContent.length < state.streamTargetContent.length
  ) {
    requestAnimationFrame(stepStreamAnimation);
  } else {
    streamLoopRunning = false;
  }
}

function ensureStreamAnimation() {
  if (streamLoopRunning) return;
  streamLoopRunning = true;
  requestAnimationFrame(stepStreamAnimation);
}

/**
 * Счётчики хода: заполненность контекстного окна (кольцо в шапке) и скорость
 * генерации.
 *
 * Точные данные приходят от Rust в конце хода (`output_tokens` + `elapsed_ms`
 * и `context_progress` из `usage_breakdown`). Пока ход идёт, скорость и
 * заполненность кольца оцениваются на лету: по числу пришедших символов
 * ответа и по калибровке, выученной на предыдущих ходах.
 */
const USAGE_RING_CIRCUMFERENCE = 2 * Math.PI * 8; // радиус кольца r = 8
const USAGE_DEFAULT_CHARS_PER_TOKEN = 3;

function usageCalib() {
  const calib = state.contextCalib;
  if (!calib || !(calib.window > 0)) return null;
  return calib;
}

function charsPerToken() {
  const calib = state.contextCalib;
  const value = calib && calib.charsPerToken > 0 ? calib.charsPerToken : 0;
  return value > 0 ? value : USAGE_DEFAULT_CHARS_PER_TOKEN;
}

function formatUsagePercent(progress) {
  const pct = Math.max(0, Math.min(100, progress * 100));
  const text = pct < 10 && pct > 0 ? pct.toFixed(1) : Math.round(pct);
  return `${text}%`;
}

function ensureUsageState() {
  if (!state.usage) {
    state.usage = {
      progress: 0,
      progressExact: false,
      tokenUsage: 0,
      inputTokens: 0,
      outputTokens: 0,
      elapsedMs: 0,
      liveTokens: 0,
      liveSpeed: 0,
      speed: 0,
      speedExact: false,
      startedAt: 0,
      frozenElapsedMs: 0
    };
  }
  return state.usage;
}

/**
 * Применяет очередную порцию счётчиков от Rust.
 */
function applyUsage(usage) {
  if (!usage) return;
  const u = ensureUsageState();
  const tokenUsage = Number(usage.tokenUsage) || 0;
  const inputTokens = Number(usage.inputTokens) || 0;
  const outputTokens = Number(usage.outputTokens) || 0;
  const elapsedMs = Number(usage.elapsedMs) || 0;

  u.tokenUsage = tokenUsage;
  u.inputTokens = inputTokens;
  u.outputTokens = outputTokens;
  u.elapsedMs = elapsedMs;

  // Точная заполненность контекста приходит только в конце хода.
  const progress = Number(usage.contextProgress) || 0;
  if (progress > 0) {
    u.progress = Math.min(1, progress);
    u.progressExact = true;

    // Калибруем размер окна: DeepSeek отдаёт долю занятого контекста,
    // поэтому окно восстанавливается из расхода токенов этой же части.
    const used = Math.max(tokenUsage, inputTokens + outputTokens);
    if (used > 0) {
      const calib = state.contextCalib || {};
      state.contextCalib = {
        window: used / progress,
        base: Math.max(0, used - outputTokens),
        charsPerToken: calib.charsPerToken || charsPerToken()
      };
      saveJsonStore(CONTEXT_CALIB_KEY, state.contextCalib);
    }
  }

  // Точная скорость: выходные токены делим на реальное время генерации.
  if (outputTokens > 0 && elapsedMs > 0) {
    u.speed = (outputTokens * 1000) / elapsedMs;
    u.speedExact = true;

    // Уточняем токенизатор: сколько символов приходится на один токен.
    const chars = state.streamTargetContent.length + state.streamTargetThinking.length;
    if (chars > 0) {
      const ratio = chars / outputTokens;
      if (ratio > 1.2 && ratio < 8) {
        const calib = state.contextCalib || {};
        state.contextCalib = { ...calib, charsPerToken: ratio };
        saveJsonStore(CONTEXT_CALIB_KEY, state.contextCalib);
      }
    }
  }

  renderUsage();
}

/**
 * Отмечает момент появления первого содержимого — с этого момента считается
 * скорость генерации.
 */
function markUsageStarted() {
  const u = state.usage;
  if (!u || u.startedAt) return;
  u.startedAt = performance.now();
}

/**
 * Живая оценка счётчиков во время генерации: обновляется по таймеру, чтобы
 * скорость считалась максимально часто, а кольцо — заполнялось на лету.
 */
function updateLiveUsage() {
  const u = state.usage;
  if (!u || !state.streamingChatId) return;

  const chars = state.streamTargetContent.length + state.streamTargetThinking.length;
  u.liveTokens = chars / charsPerToken();

  const elapsed = u.frozenElapsedMs || (u.startedAt ? performance.now() - u.startedAt : 0);
  if (elapsed > 0) {
    u.liveSpeed = (u.liveTokens * 1000) / elapsed;
  }

  // Кольцо: до конца хода точной доли нет, оцениваем по калибровке.
  const calib = usageCalib();
  if (calib && !u.progressExact) {
    u.progress = Math.min(1, (calib.base + u.liveTokens) / calib.window);
  }
}

function startUsageTimer() {
  stopUsageTimer();
  state.usageTimer = setInterval(() => {
    updateLiveUsage();
    renderUsage();
  }, 120);
}

function stopUsageTimer() {
  if (state.usageTimer) {
    clearInterval(state.usageTimer);
    state.usageTimer = null;
  }
}

/**
 * Фиксирует момент окончания генерации: живая скорость перестаёт «убегать»
 * после завершения хода, пока точное значение ещё не пришло от Rust.
 */
function freezeUsage() {
  const u = state.usage;
  if (!u) return;
  if (!u.frozenElapsedMs && u.startedAt) {
    u.frozenElapsedMs = performance.now() - u.startedAt;
  }
  updateLiveUsage();
}

function renderUsage() {
  const node = el('stream-usage');
  if (!node) return;
  const usage = state.usage;
  const ring = node.querySelector('.usage-ring-fill');
  const ctxLabel = node.querySelector('.usage-context');
  const speedLabel = node.querySelector('.usage-speed');

  if (!usage) {
    if (ring) ring.style.strokeDashoffset = String(USAGE_RING_CIRCUMFERENCE);
    if (ctxLabel) ctxLabel.textContent = '—';
    if (speedLabel) speedLabel.textContent = '—';
    node.classList.remove('is-warn');
    node.title = 'Контекстное окно и скорость генерации';
    return;
  }

  const progress = Math.max(0, Math.min(1, Number(usage.progress) || 0));
  if (ring) ring.style.strokeDashoffset = String(USAGE_RING_CIRCUMFERENCE * (1 - progress));

  const percentText = progress > 0 ? formatUsagePercent(progress) : '—';
  if (ctxLabel) ctxLabel.textContent = percentText;

  const speed = usage.speedExact ? usage.speed : (usage.liveSpeed || 0);
  const speedText = speed > 0 ? `${Math.round(speed)} ток/с` : '—';
  if (speedLabel) speedLabel.textContent = speedText;

  node.classList.toggle('is-warn', progress >= 0.8);
  node.title = usage.progressExact
    ? `Контекст: ${percentText} · Скорость: ${speedText}`
    : `Контекст: ${percentText} (оценка) · Скорость: ${speedText}`;
}

function renderComposer() {  const busy = !!state.streamingChatId;
  const btn = el('btn-send');
  el('stream-stage').textContent = busy ? state.streamStage : '';
  btn.title = busy ? 'Остановить' : 'Отправить (Enter)';
  btn.ariaLabel = busy ? 'Остановить генерацию' : 'Отправить сообщение';
  btn.innerHTML = busy
    ? '<svg class="ico" viewBox="0 0 16 16"><rect x="4" y="4" width="8" height="8" rx="1"/></svg>'
    : '<svg class="ico" viewBox="0 0 16 16"><g class="arrow-grp"><line x1="8" y1="12.5" x2="8" y2="3.5"/><path d="M4.5 7 8 3.5 11.5 7"/></g></svg>';
  renderComposerChips();
}

function renderAll() {
  renderSidebar();
  renderTopbar();
  renderMessages();
  renderComposer();
  renderArtifactPanel();
}

async function refreshStatus() {
  const acc = activeAccount();
  if (!acc) return;
  try {
    state.browserStatus = await invoke('browser_status', { accountId: acc.id });
    renderSidebar();
  } catch { /* ignore */ }
}

async function selectChat(chatId) {
  state.data.activeChatId = chatId;
  renderAll();
  invoke('select_chat', { chatId }).catch(() => {});
}

async function createNewChat() {
  const acc = activeAccount();
  if (!acc) {
    openAccountsModal();
    return null;
  }
  const prev = activeChat();
  let chat = await invoke('create_chat', {
    accountId: acc.id,
    presetId: prev?.presetId || null,
    thinking: !!prev?.thinkingEnabled,
    search: !!prev?.searchEnabled
  });
  if (prev && (prev.agentEnabled || prev.agentAutoApprove || prev.workspaceDir)) {
    chat = await invoke('update_chat_meta', {
      chatId: chat.id,
      agentEnabled: !!prev.agentEnabled,
      agentAutoApprove: !!prev.agentAutoApprove,
      workspaceDir: prev.workspaceDir || ''
    });
  }
  state.data.chats.unshift(chat);
  state.data.activeChatId = chat.id;
  state.justCreatedChatId = chat.id;
  renderAll();
  if (asciiRipple) {
    const host = el('chat-canvas');
    if (host) {
      const r = host.getBoundingClientRect();
      asciiRipple(r.width * 0.5, r.height * 0.45);
    } else {
      asciiRipple();
    }
  }
  el('prompt-input').focus();
  return chat;
}

async function deleteChat(chatId) {
  const nextActive = await invoke('delete_chat', { chatId });
  state.data.chats = state.data.chats.filter((c) => c.id !== chatId);
  state.data.activeChatId = nextActive;
  renderAll();
}

function requestToolApproval(messageId, toolName, args) {
  return new Promise((resolve) => {
    state.pendingApproval = {
      messageId,
      label: describeToolCall(toolName, args),
      resolve: (choice) => {
        state.pendingApproval = null;
        resolve(choice);
      }
    };
    state.streamPhase = 'confirm';
    state.streamStage = 'Ожидание подтверждения…';
    renderMessages();
    renderComposer();
  });
}

function describeToolStage(name) {
  const t = String(name || '').toLowerCase();
  if (t === 'read' || t === 'read_file' || t === 'view_file') return 'Чтение файла…';
  if (t === 'write' || t === 'write_file' || t === 'create_file') return 'Запись файла…';
  if (t === 'edit' || t === 'edit_file') return 'Правка файла…';
  if (t === 'memory' || t === 'remember' || t === 'recall') return 'Память о вас…';
  if (t === 'question' || t === 'ask') return 'Ожидание ответа…';
  if (t === 'subagent' || t === 'spawn_subagent' || t === 'delegate') return 'Работа субагента…';
  if (t === 'shell' || t === 'bash' || t === 'sh' || t === 'powershell' || t === 'cmd' || t === 'exec' || t === 'terminal') {
    return 'Выполнение команды…';
  }
  return 'Выполнение инструмента…';
}

function requestUserQuestion(messageId, args) {
  const a = args && typeof args === 'object' ? args : {};
  return new Promise((resolve) => {
    state.pendingQuestion = {
      messageId,
      question: a.question || 'Уточните выбор',
      options: Array.isArray(a.options) ? a.options : [],
      resolve: (answer) => {
        state.pendingQuestion = null;
        resolve(answer);
      }
    };
    state.streamPhase = 'confirm';
    state.streamStage = 'Ожидание ответа…';
    renderMessages();
    renderComposer();
  });
}

function pauseMs(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Находит исходный запрос пользователя для перегенерации ответа `msgId`.
 */
function findRegenerationRequest(chat, msgId) {
  const messages = (chat && chat.messages) || [];
  const idx = messages.findIndex((m) => m.id === msgId);
  if (idx === -1) return null;
  const prevUser = [...messages.slice(0, idx)]
    .reverse()
    .find((m) => m.role === 'user' && !m.hidden);
  if (!prevUser || !prevUser.content.trim()) return null;
  return prevUser.content;
}

/**
 * Перегенерация: повторяет исходный запрос и заменяет прежний ответ модели
 * новым (а не добавляет в переписку ещё одну пару сообщений).
 */
async function regenerateMessage(msgId) {
  if (state.streamingChatId) return;
  const chat = activeChat();
  if (!chat) return;
  const request = findRegenerationRequest(chat, msgId);
  if (!request) return;
  await sendPromptText(request, { regenerateId: msgId });
}

async function sendPromptText(rawText, opts = {}) {
  const options = opts || {};
  const regenerateId = options.regenerateId || '';
  const text = String(rawText || '').trim();
  if (!text || state.streamingChatId) return;

  if (!activeAccount()) {
    openAccountsModal();
    return;
  }

  let chat = activeChat();
  if (!chat) {
    chat = await createNewChat();
    if (!chat) return;
  }

  const input = el('prompt-input');
  showBanner('');
  input.value = '';
  syncPlaceholderVisibility();
  autoResizeInput();

  // Оценка прошлого ответа влияет ровно на один следующий запрос.
  const feedback = regenerateId ? null : feedbackHintForChat(chat);
  const hintText = feedback ? feedback.hint : '';

  if (!regenerateId) {
    chat.messages.push({
      id: 'local-' + Date.now(),
      role: 'user',
      content: text,
      thinking: '',
      createdAt: new Date().toISOString()
    });
    if (chat.title === 'Новый чат') {
      chat.title = text.length > 44 ? text.slice(0, 44) + '…' : text;
    }
  }

  if (asciiRipple) {
    const host = el('chat-canvas');
    const sendBtn = el('btn-send');
    if (host && sendBtn) {
      const hRect = host.getBoundingClientRect();
      const bRect = sendBtn.getBoundingClientRect();
      asciiRipple(bRect.left + bRect.width * 0.5 - hRect.left, bRect.top + bRect.height * 0.5 - hRect.top);
    } else {
      asciiRipple();
    }
  }

  state.streamingChatId = chat.id;
  state.streamPhase = 'generating';
  state.agentStopRequested = false;
  state.streamTargetThinking = '';
  state.streamTargetContent = '';
  state.streamShownThinking = '';
  state.streamShownContent = '';
  state.thinkingAutoClosed = false;
  state.streamStage = 'Подключение…';
  const previousUsage = state.usage;
  state.usage = null;
  const usageState = ensureUsageState();
  // В начале хода не гасим кольцо: до новых данных показываем прошлую
  // заполненность контекста.
  if (previousUsage && previousUsage.progress > 0) {
    usageState.progress = previousUsage.progress;
  }
  renderUsage();
  startUsageTimer();
  renderAll();

  const MAX_AGENT_STEPS = 16;
  let outgoingText = text;
  let outgoingHidden = false;
  let totalToolChars = 0;

  try {
    for (let step = 0; step < MAX_AGENT_STEPS; step++) {
      if (state.agentStopRequested) break;

      if (step > 0) {
        state.streamPhase = 'generating';
        state.streamTargetThinking = '';
        state.streamTargetContent = '';
        state.streamShownThinking = '';
        state.streamShownContent = '';
        state.thinkingAutoClosed = false;
        state.streamStage = 'Анализ результата…';
        // Новый шаг агента — новый отсчёт скорости.
        if (state.usage) {
          state.usage.startedAt = 0;
          state.usage.frozenElapsedMs = 0;
          state.usage.liveTokens = 0;
          state.usage.liveSpeed = 0;
        }
        streamLoopRunning = false;
        renderAll();
      }

      const payload = { chatId: chat.id, text: outgoingText, hidden: outgoingHidden };
      if (step === 0) {
        if (regenerateId) payload.regenerate = regenerateId;
        if (hintText) payload.hint = hintText;
      }
      const resp = await invoke('send_message', payload);
      if (resp.result?.usage) applyUsage(resp.result.usage);
      const idx = state.data.chats.findIndex((c) => c.id === chat.id);
      if (idx !== -1) {
        state.data.chats[idx] = resp.chat;
        chat = resp.chat;
      }

      if (step === 0) {
        if (feedback?.msgId) markFeedbackApplied(feedback.msgId);
        // При перегенерации оценка и закрепление переносятся на новый ответ.
        if (regenerateId && resp.result?.ok) {
          const newAnswer = [...(resp.chat?.messages || [])]
            .reverse()
            .find((m) => m.role === 'assistant');
          if (newAnswer) {
            if (state.feedback[regenerateId]) {
              state.feedback[newAnswer.id] = { ...state.feedback[regenerateId], applied: false };
              delete state.feedback[regenerateId];
              saveJsonStore(FEEDBACK_KEY, state.feedback);
            }
            const pinned = state.pins[chat.id] || [];
            const pinIdx = pinned.indexOf(regenerateId);
            if (pinIdx !== -1) {
              pinned[pinIdx] = newAnswer.id;
              state.pins[chat.id] = pinned;
              saveJsonStore(PINS_KEY, state.pins);
            }
          }
        }
      }

      if (!resp.result.ok) {
        if (step === 0 && resp.result.error && !regenerateId) {
          input.value = text;
          syncPlaceholderVisibility();
          autoResizeInput();
        }
        if (resp.result.captcha) {
          openCaptchaModal(chat.accountId);
        }
        if (resp.result.error) {
          const expired = markAccountExpired(resp.result.error, chat.accountId);
          showBanner(resp.result.error, { error: true, openBrowser: !resp.result.captcha && !resp.result.providerLimited, login: expired, accountId: chat.accountId });
          if (expired) renderAccountsModal();
        }
        break;
      }

      if (!chat.agentEnabled || state.agentStopRequested) break;

      const lastMsg = chat.messages[chat.messages.length - 1];
      if (!lastMsg || lastMsg.role !== 'assistant') break;

      // В одном ответе модели может быть несколько вызовов (обычно это DSML-блок).
      const toolCalls = extractToolCalls(lastMsg.content);
      if (!toolCalls.length) {
        // Нераспознанная разметка не должна молча превратиться в «пустой успешный ответ».
        if (hasUnparsedDsml(lastMsg.content)) {
          showBanner('Модель вернула вызов инструмента в нераспознанном формате DSML.', { error: true });
        }
        break;
      }

      if (!Array.isArray(lastMsg.toolEvents)) lastMsg.toolEvents = [];
      const toolOutputs = [];

      for (const toolCall of toolCalls) {
        if (isMutatingTool(toolCall.tool) && !chat.agentAutoApprove) {
          const decision = await requestToolApproval(lastMsg.id, toolCall.tool, toolCall.args);
          if (decision === 'always') {
            const updatedMeta = await invoke('update_chat_meta', {
              chatId: chat.id,
              agentAutoApprove: true
            });
            const ci = state.data.chats.findIndex((c) => c.id === chat.id);
            if (ci !== -1) {
              state.data.chats[ci] = updatedMeta;
              chat = updatedMeta;
            }
            renderTopbar();
          } else if (decision === 'deny') {
            const deniedEvent = {
              ok: false,
              tool: toolCall.tool,
              kind: toolCall.tool,
              title: describeToolCall(toolCall.tool, toolCall.args),
              summary: 'Отклонено пользователем',
              detail: '',
              outputForModel: `TOOL=${toolCall.tool} STATUS=DENIED\nПользователь отклонил выполнение этого действия.`
            };
            lastMsg.toolEvents.push({ ...deniedEvent, phase: 'done' });
            renderMessages();
            toolOutputs.push(deniedEvent.outputForModel);
            await pauseMs(350);
            continue;
          }
        }

        let execArgs = toolCall.args;
        const toolLc = toolCall.tool.toLowerCase();
        if (toolLc === 'question' || toolLc === 'ask') {
          const answer = await requestUserQuestion(lastMsg.id, toolCall.args);
          if (state.agentStopRequested) break;
          execArgs = { ...(toolCall.args || {}), answer };
        }

        const runningIdx = lastMsg.toolEvents.length;
        lastMsg.toolEvents.push({
          ok: true,
          tool: toolCall.tool,
          kind: toolCall.tool,
          title: describeToolCall(toolCall.tool, execArgs),
          summary: 'Выполняется…',
          detail: '',
          phase: 'running'
        });
        state.streamPhase = 'tool';
        state.streamStage = describeToolStage(toolCall.tool);
        renderMessages();
        renderComposer();

        const toolResult = await invoke('execute_agent_tool', {
          chatId: chat.id,
          messageId: lastMsg.id,
          tool: toolCall.tool,
          args: execArgs
        });

        if (typeof toolResult.userMemory === 'string') {
          state.data.userMemory = toolResult.userMemory;
        }
        if (Array.isArray(toolResult.skills)) {
          state.data.skills = toolResult.skills;
        }
        if (Array.isArray(toolResult.presets)) {
          state.data.presets = toolResult.presets;
        }

        lastMsg.toolEvents[runningIdx] = { ...toolResult, phase: 'done' };
        renderMessages();

        if (state.agentStopRequested) break;
        await pauseMs(600);
        toolOutputs.push(toolResult.outputForModel);
      }

      if (!toolOutputs.length) break;
      if (state.agentStopRequested || step + 1 >= MAX_AGENT_STEPS) break;
      const joinedOut = toolOutputs.join('\n\n');
      totalToolChars += joinedOut.length;
      const nextStepNum = step + 2;
      const stepNote = nextStepNum >= MAX_AGENT_STEPS
        ? `[шаг ${nextStepNum}/${MAX_AGENT_STEPS} — последний шаг, подводи итог для пользователя без вызова инструментов | вывод ${totalToolChars} симв.]`
        : `[шаг ${nextStepNum}/${MAX_AGENT_STEPS} | вывод ${totalToolChars} симв.]`;
      outgoingText = `${stepNote}\n[TOOL OUTPUT]\n${joinedOut}`;
      outgoingHidden = true;
    }
  } catch (err) {
    if (chat.messages.length && chat.messages[chat.messages.length - 1].role === 'user') {
      chat.messages.pop();
    }
    if (outgoingHidden === false) {
      input.value = text;
      syncPlaceholderVisibility();
      autoResizeInput();
    }
    const errorText = String(err);
    const captchaRequired = /captcha|verification required/i.test(errorText);
    if (captchaRequired) openCaptchaModal(chat.accountId);
    showBanner(errorText, { error: true, openBrowser: !captchaRequired, login: markAccountExpired(errorText, chat.accountId), accountId: chat.accountId });
  } finally {
    if (state.pendingApproval) {
      state.pendingApproval.resolve('deny');
    }
    if (state.pendingQuestion) {
      state.pendingQuestion.resolve('');
    }
    freezeUsage();
    stopUsageTimer();
    renderUsage();
    state.streamingChatId = null;
    state.streamPhase = 'idle';
    state.agentStopRequested = false;
    state.streamTargetThinking = '';
    state.streamTargetContent = '';
    state.streamShownThinking = '';
    state.streamShownContent = '';
    state.thinkingAutoClosed = false;
    state.streamStage = '';
    streamLoopRunning = false;
    await refreshStatus();
    renderAll();
    el('prompt-input').focus();
  }
}

async function sendMessage() {
  if (state.streamingChatId) {
    state.agentStopRequested = true;
    if (state.pendingApproval) {
      state.pendingApproval.resolve('deny');
    }
    if (state.pendingQuestion) {
      state.pendingQuestion.resolve('');
    }
    const acc = activeAccount();
    if (acc) await invoke('stop_generation', { accountId: acc.id });
    return;
  }
  const input = el('prompt-input');
  await sendPromptText(input.value);
}

async function openBrowserWindow(windowed, accountId = null) {
  const acc = accountId
    ? state.accounts.find((item) => item.id === accountId)
    : activeAccount();
  if (!acc) return accountId ? showBanner('Аккаунт чата больше не существует.', { error: true }) : openAccountsModal();
  try {
    const status = await invoke('browser_open', { accountId: acc.id, windowed });
    if (acc.id === state.data.activeAccountId) state.browserStatus = status;
    renderSidebar();
  } catch (err) {
    showBanner(String(err), { error: true });  }
}

async function sleepBrowser() {
  const acc = activeAccount();
  if (!acc) return;
  state.browserStatus = await invoke('browser_stop', { accountId: acc.id });
  renderSidebar();
}

/* Accounts modal */
async function openAccountsModal() {
  el('modal-accounts').classList.remove('hidden');
  state.browsers = await invoke('list_installed_browsers');
  renderAccountsModal();
}

function renderAccountsModal() {
  const list = el('accounts-list');
  list.innerHTML = '';
  if (!state.accounts.length) {
    list.innerHTML = '<div class="list-card-sub">Аккаунтов пока нет.</div>';
  }
  for (const acc of state.accounts) {
    const card = document.createElement('div');
    card.className = 'list-card' + (acc.id === state.data.activeAccountId ? ' active' : '');

    const meta = document.createElement('div');
    meta.className = 'list-card-meta';
    meta.innerHTML = `
      <div class="list-card-title">${escapeHtml(acc.label)}</div>
      <div class="list-card-sub">${accountStatusLabel(acc)}</div>`;
    card.appendChild(meta);

    const actions = document.createElement('div');
    actions.className = 'list-card-actions';

    if (acc.id !== state.data.activeAccountId) {
      const useBtn = document.createElement('button');
      useBtn.className = 'btn-secondary';
      useBtn.textContent = 'Выбрать';
      useBtn.onclick = async () => {
        state.data.activeAccountId = acc.id;
        state.browserStatus = await invoke('set_active_account', { accountId: acc.id });
        renderAll();
        renderAccountsModal();
      };
      actions.appendChild(useBtn);
    }

    const loginBtn = document.createElement('button');
    loginBtn.className = state.expiredAccounts.has(acc.id) ? 'btn-secondary' : 'btn-ghost-sm';
    loginBtn.textContent = 'Войти';
    loginBtn.onclick = () => runAccountLogin(acc, loginBtn);
    actions.appendChild(loginBtn);

    const delBtn = document.createElement('button');
    delBtn.className = 'btn-ghost-sm';
    delBtn.textContent = 'Удалить';
    delBtn.onclick = async () => {
      await invoke('remove_account', { accountId: acc.id });
      state.accounts = state.accounts.filter((a) => a.id !== acc.id);
      if (state.data.activeAccountId === acc.id) {
        state.data.activeAccountId = state.accounts[0]?.id || null;
      }
      renderAccountsModal();
      renderAll();
    };
    actions.appendChild(delBtn);

    card.appendChild(actions);
    list.appendChild(card);
  }

  const newSel = el('new-acc-browser');
  const impSel = el('import-browser-select');
  newSel.innerHTML = '';
  impSel.innerHTML = '';
  for (const b of state.browsers) {
    const o1 = document.createElement('option');
    o1.value = b.name;
    o1.textContent = b.label;
    newSel.appendChild(o1);

    const o2 = document.createElement('option');
    o2.value = b.name;
    o2.textContent = b.label;
    impSel.appendChild(o2);
  }
  updateImportProfiles();
}

function updateImportProfiles() {
  const browserName = el('import-browser-select').value;
  const browser = state.browsers.find((b) => b.name === browserName);
  const profSel = el('import-profile-select');
  profSel.innerHTML = '';
  if (!browser || !browser.profiles.length) {
    const opt = document.createElement('option');
    opt.value = '';
    opt.textContent = 'Нет профилей';
    profSel.appendChild(opt);
    return;
  }
  for (const p of browser.profiles) {
    const opt = document.createElement('option');
    opt.value = p.dir;
    opt.textContent = p.email ? `${p.name} (${p.email})` : p.name;
    profSel.appendChild(opt);
  }
}

/* Settings, Skills, Memory & Presets modal */
function switchSettingsTab(tabName) {
  state.settingsTab = tabName || 'general';
  document.querySelectorAll('.settings-tab').forEach((btn) => {
    const active = btn.dataset.settingsTab === state.settingsTab;
    btn.classList.toggle('active', active);
    btn.setAttribute('aria-selected', active ? 'true' : 'false');
  });
  el('settings-pane-general').classList.toggle('hidden', state.settingsTab !== 'general');
  el('settings-pane-skills').classList.toggle('hidden', state.settingsTab !== 'skills');
  el('settings-pane-memory').classList.toggle('hidden', state.settingsTab !== 'memory');
}

function parseSkillMarkdown(rawText) {
  let name = '';
  let desc = '';
  let prompt = String(rawText || '').trim();
  const fm = prompt.match(/^---\s*\r?\n([\s\S]*?)\r?\n---\s*\r?\n([\s\S]*)$/);
  if (fm) {
    const yaml = fm[1];
    prompt = fm[2].trim();
    const nm = yaml.match(/^name:\s*(.+)$/m);
    if (nm) name = nm[1].replace(/['"]/g, '').trim();
    const dm = yaml.match(/^description:\s*(.+)$/m);
    if (dm) desc = dm[1].replace(/['"]/g, '').trim();
  } else {
    const h1 = prompt.match(/^#\s+(.+)$/m);
    if (h1) name = h1[1].trim();
  }
  if (!desc) {
    const line = prompt.split('\n').map((l) => l.trim()).find((l) => l && !l.startsWith('#')) || '';
    desc = line.slice(0, 110);
  }
  return { name: name || 'Скилл', desc, prompt };
}

function renderSkillsList() {
  const list = el('skills-list');
  if (!list) return;
  const skills = Array.isArray(state.data.skills) ? state.data.skills : [];
  list.innerHTML = '';
  if (!skills.length) {
    list.innerHTML = '<div class="list-card-sub">Скиллов пока нет. Добавьте ниже или просто киньте агенту ссылку в чат — он сам сохранит .md в папку skills.</div>';
    return;
  }
  for (const sk of skills) {
    const card = document.createElement('div');
    card.className = 'list-card';
    card.innerHTML = `
      <div class="list-card-meta">
        <div class="list-card-title">${escapeHtml(sk.name)}</div>
        ${sk.desc ? `<div class="list-card-sub">${escapeHtml(sk.desc)}</div>` : ''}
        <details class="skill-prompt-details">
          <summary>Инструкция</summary>
          <pre class="skill-prompt-pre">${escapeHtml(sk.prompt || '')}</pre>
        </details>
      </div>
      <div class="list-card-actions">
        <label class="du-switch" title="Включить или выключить скилл">
          <input type="checkbox" ${sk.enabled ? 'checked' : ''} />
          <span class="du-slider"></span>
        </label>
        <button class="btn-ghost-sm del-skill-btn" type="button">Удалить</button>
      </div>`;
    const toggle = card.querySelector('input[type="checkbox"]');
    toggle.onchange = async () => {
      state.data.skills = await invoke('toggle_agent_skill', {
        skillId: sk.id,
        enabled: toggle.checked
      });
      renderSkillsList();
    };
    card.querySelector('.del-skill-btn').onclick = async () => {
      state.data.skills = await invoke('delete_agent_skill', { skillId: sk.id });
      renderSkillsList();
    };
    list.appendChild(card);
  }
}

function renderMemoryTab() {
  const inp = el('user-memory-input');
  if (inp) inp.value = state.data.userMemory || '';
}

function openSettingsModal() {
  el('modal-settings').classList.remove('hidden');
  const limitSel = el('select-output-limit');
  if (limitSel) limitSel.value = String(state.data.agentOutputLimit || 10000);
  switchSettingsTab(state.settingsTab || 'general');
  refreshStatus();
  renderPresetsList();
  renderSkillsList();
  renderMemoryTab();
}

function renderPresetsList() {
  const list = el('presets-list');
  list.innerHTML = '';
  for (const p of state.data.presets) {
    const card = document.createElement('div');
    card.className = 'list-card';
    card.innerHTML = `
      <div class="list-card-meta">
        <div class="list-card-title">${escapeHtml(p.name)}</div>
        <div class="list-card-sub truncate">${escapeHtml(p.systemPrompt)}</div>
      </div>`;
    const actions = document.createElement('div');
    actions.className = 'list-card-actions';

    const editBtn = document.createElement('button');
    editBtn.className = 'btn-ghost-sm';
    editBtn.textContent = 'Изменить';
    editBtn.onclick = () => {
      el('preset-id').value = p.id;
      el('preset-name').value = p.name;
      el('preset-prompt').value = p.systemPrompt;
    };
    actions.appendChild(editBtn);

    const delBtn = document.createElement('button');
    delBtn.className = 'btn-ghost-sm';
    delBtn.textContent = 'Удалить';
    delBtn.onclick = async () => {
      state.data.presets = await invoke('delete_preset', { presetId: p.id });
      renderPresetsList();
      renderTopbar();
      renderComposerChips();
    };
    actions.appendChild(delBtn);
    card.appendChild(actions);
    list.appendChild(card);
  }
}

function autoResizeInput() {
  const ta = el('prompt-input');
  ta.style.height = 'auto';
  ta.style.height = Math.min(ta.scrollHeight, 220) + 'px';
}


function wireEvents() {
  const appWin = window.__TAURI__?.window?.getCurrentWindow?.();
  if (appWin) {
    el('btn-win-min').onclick = () => appWin.minimize();
    el('btn-win-max').onclick = () => appWin.toggleMaximize();
    el('btn-win-close').onclick = () => appWin.close();
  }

  el('btn-new-chat').onclick = createNewChat;
  el('chat-search').oninput = (e) => {
    state.searchQuery = e.target.value;
    renderSidebar();
  };
  el('btn-open-accounts').onclick = openAccountsModal;
  el('btn-open-settings').onclick = openSettingsModal;
  el('btn-toggle-theme').onclick = () => toggleThemeWithTransition();
  el('btn-toggle-window').onclick = () => openBrowserWindow(true);
  el('btn-sleep-browser').onclick = sleepBrowser;
  el('btn-send').onclick = sendMessage;

  el('btn-close-artifact').onclick = closeArtifactPanel;
  el('tab-artifact-code').onclick = () => {
    state.artifact.tab = 'code';
    renderArtifactPanel();
  };
  el('tab-artifact-preview').onclick = () => {
    state.artifact.tab = 'preview';
    renderArtifactPanel();
  };
  el('btn-copy-artifact').onclick = async () => {
    await navigator.clipboard.writeText(state.artifact.code);
    const btn = el('btn-copy-artifact');
    const orig = btn.innerHTML;
    btn.innerHTML = TOOL_CHECK_SVG;
    setTimeout(() => { btn.innerHTML = orig; }, 1200);
  };

  el('prompt-input').addEventListener('input', () => {
    syncPlaceholderVisibility();
    autoResizeInput();
  });
  el('prompt-input').addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      sendMessage();
    }
  });

  document.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') {
      closePresetMenu();
      closeWorkspaceMenu();
      document.querySelectorAll('.modal').forEach((m) => m.classList.add('hidden'));
      if (state.artifact.open) closeArtifactPanel();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      el('chat-search').focus();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'n') {
      e.preventDefault();
      createNewChat();
    }
  });

  el('btn-pins').onclick = (e) => {
    e.stopPropagation();
    jumpToNextPin();
  };

  el('btn-chat-menu').onclick = (e) => {
    e.stopPropagation();
    const menu = el('chat-more-menu');
    const willOpen = menu.dataset.open !== 'true';
    closeWorkspaceMenu();
    menu.dataset.open = willOpen ? 'true' : 'false';
    el('btn-chat-menu').setAttribute('aria-expanded', willOpen ? 'true' : 'false');
  };

  el('btn-workspace-menu').onclick = (e) => {
    e.stopPropagation();
    const menu = el('workspace-menu');
    const willOpen = menu.dataset.open !== 'true';
    closePresetMenu();
    if (willOpen) {
      renderWorkspaceMenu('');
      menu.dataset.open = 'true';
      el('btn-workspace-menu').setAttribute('aria-expanded', 'true');
      const input = menu.querySelector('.ws-menu-search');
      if (input) {
        input.value = '';
        input.focus();
      }
    } else {
      closeWorkspaceMenu();
    }
  };

  document.addEventListener('click', (e) => {
    if (!e.target.closest('#chat-more-picker')) closePresetMenu();
    if (!e.target.closest('#workspace-picker')) closeWorkspaceMenu();
  });

  el('btn-toggle-thinking').onclick = async () => {
    let chat = activeChat();
    if (!chat) chat = await createNewChat();
    if (!chat) return;
    const updated = await invoke('update_chat_meta', {
      chatId: chat.id,
      thinkingEnabled: !chat.thinkingEnabled
    });
    const idx = state.data.chats.findIndex((c) => c.id === chat.id);
    if (idx !== -1) state.data.chats[idx] = updated;
    renderTopbar();
    renderComposerChips();
  };

  el('btn-toggle-search').onclick = async () => {
    let chat = activeChat();
    if (!chat) chat = await createNewChat();
    if (!chat) return;
    const updated = await invoke('update_chat_meta', {
      chatId: chat.id,
      searchEnabled: !chat.searchEnabled
    });
    const idx = state.data.chats.findIndex((c) => c.id === chat.id);
    if (idx !== -1) state.data.chats[idx] = updated;
    renderTopbar();
    renderComposerChips();
  };

  el('btn-toggle-agent').onclick = async () => {
    let chat = activeChat();
    if (!chat) chat = await createNewChat();
    if (!chat) return;
    const updated = await invoke('update_chat_meta', {
      chatId: chat.id,
      agentEnabled: !chat.agentEnabled
    });
    const idx = state.data.chats.findIndex((c) => c.id === chat.id);
    if (idx !== -1) state.data.chats[idx] = updated;
    renderTopbar();
    renderComposerChips();
  };

  el('btn-pick-workspace').onclick = pickAndSetWorkspace;

  el('btn-toggle-auto').onclick = async () => {
    let chat = activeChat();
    if (!chat) chat = await createNewChat();
    if (!chat) return;
    const updated = await invoke('update_chat_meta', {
      chatId: chat.id,
      agentAutoApprove: !chat.agentAutoApprove
    });
    const idx = state.data.chats.findIndex((c) => c.id === chat.id);
    if (idx !== -1) state.data.chats[idx] = updated;
    renderTopbar();
  };

  el('select-idle').onchange = async (e) => {
    const minutes = Number(e.target.value) || 0;
    state.data.idleSleepMinutes = minutes;
    await invoke('set_idle_sleep', { minutes });
  };

  el('messages').addEventListener('click', async (e) => {
    const starter = e.target.closest('.starter-pill');
    if (starter) {
      const item = STARTER_PROMPTS[Number(starter.dataset.starter)];
      if (item) {
        const ta = el('prompt-input');
        ta.value = item.prompt;
        syncPlaceholderVisibility();
        autoResizeInput();
        ta.focus();
      }
      return;
    }

    const expandBtn = e.target.closest('.code-expand-btn');
    if (expandBtn) {
      const wrap = expandBtn.closest('.code-wrap');
      if (wrap) {
        const collapsed = wrap.classList.toggle('is-collapsed');
        const lines = wrap.dataset.lines || '';
        expandBtn.textContent = collapsed ? `Развернуть код (${lines} строк)` : 'Свернуть код';
      }
      return;
    }

    const artBtn = e.target.closest('.open-artifact-btn');
    if (artBtn) {
      const code = decodeURIComponent(artBtn.dataset.code || '');
      const lang = artBtn.dataset.lang || 'text';
      openArtifactPanel(activeChat()?.title || 'Артефакт', lang, code);
      return;
    }

    const copyBtn = e.target.closest('.copy-code-btn');
    if (copyBtn) {
      const code = decodeURIComponent(copyBtn.dataset.code || '');
      await navigator.clipboard.writeText(code);
      copyBtn.innerHTML = TOOL_CHECK_SVG;
      setTimeout(() => { copyBtn.innerHTML = TOOL_COPY_SVG; }, 1200);
    }
  });

  document.querySelectorAll('.close-modal').forEach((btn) => {
    btn.onclick = () => el(btn.dataset.close).classList.add('hidden');
  });

  el('import-browser-select').onchange = updateImportProfiles;

  el('btn-create-empty').onclick = async () => {
    const label = el('new-acc-label').value.trim() || 'DeepSeek';
    const browser = el('new-acc-browser').value || 'chrome';
    const acc = await invoke('create_empty_account', { label, browser });
    state.accounts.unshift(acc);
    state.data.activeAccountId = acc.id;
    await invoke('set_active_account', { accountId: acc.id });
    el('new-acc-label').value = '';
    renderAccountsModal();
    renderAll();
    try {
      const updated = await invoke('login_account', { accountId: acc.id });
      const idx = state.accounts.findIndex((a) => a.id === updated.id);
      if (idx !== -1) state.accounts[idx] = updated;
      renderAccountsModal();
      renderAll();
    } catch (err) {
      showBanner(String(err), { error: true });
    }
  };

  el('btn-import-profile').onclick = async () => {
    const browserName = el('import-browser-select').value;
    const profileDir = el('import-profile-select').value;
    if (!browserName || !profileDir) return;
    const browser = state.browsers.find((b) => b.name === browserName);
    const prof = browser?.profiles.find((p) => p.dir === profileDir);
    const res = await invoke('import_browser_account', {
      browserName,
      profileDir,
      label: prof?.name || browser?.label || browserName,
      email: prof?.email || ''
    });
    state.accounts.unshift(res.account);
    state.data.activeAccountId = res.account.id;
    renderAccountsModal();
    renderAll();
    if (res.warnings?.length) {
      const detail = res.warnings.slice(0, 4).join('; ');
      showBanner(
        'Профиль импортирован, но часть файлов не перенеслись (Chrome был открыт): ' +
        detail + '. Если аккаунт окажется разлогиненным, нажмите «Войти».'
      );
    }
  };

  el('btn-preset-reset').onclick = () => {
    el('preset-id').value = '';
    el('preset-name').value = '';
    el('preset-prompt').value = '';
  };

  el('btn-preset-save').onclick = async () => {
    const name = el('preset-name').value.trim();
    const systemPrompt = el('preset-prompt').value.trim();
    if (!name || !systemPrompt) return;
    const id = el('preset-id').value.trim();
    state.data.presets = await invoke('save_preset', {
      preset: { id, name, systemPrompt }
    });
    el('preset-id').value = '';
    el('preset-name').value = '';
    el('preset-prompt').value = '';
    renderPresetsList();
    renderTopbar();
    renderComposerChips();
  };

  document.querySelectorAll('.settings-tab').forEach((tabBtn) => {
    tabBtn.onclick = () => switchSettingsTab(tabBtn.dataset.settingsTab);
  });

  el('select-output-limit').onchange = async (e) => {
    const limit = Number(e.target.value) || 10000;
    state.data.agentOutputLimit = await invoke('set_agent_output_limit', { limit });
  };

  el('skill-file-input').onchange = async (e) => {
    const file = e.target.files?.[0];
    if (!file) return;
    try {
      const parsed = parseSkillMarkdown(await file.text());
      el('skill-name').value = parsed.name;
      el('skill-desc').value = parsed.desc;
      el('skill-prompt').value = parsed.prompt;
    } catch { /* ignore */ }
    e.target.value = '';
  };

  el('btn-skill-save').onclick = async () => {
    const name = el('skill-name').value.trim();
    const desc = el('skill-desc').value.trim();
    const prompt = el('skill-prompt').value.trim();
    if (!name || !prompt) return;
    state.data.skills = await invoke('save_agent_skill', {
      skill: { id: '', name, desc, prompt, enabled: true }
    });
    el('skill-name').value = '';
    el('skill-desc').value = '';
    el('skill-prompt').value = '';
    renderSkillsList();
  };

  el('btn-memory-save').onclick = async () => {
    const memory = el('user-memory-input').value;
    state.data.userMemory = await invoke('save_user_memory', { memory });
    showBanner('Память сохранена.');
  };

  el('btn-memory-clear').onclick = async () => {
    state.data.userMemory = await invoke('save_user_memory', { memory: '' });
    renderMemoryTab();
    showBanner('Память очищена.');
  };
}

function captchaSend(event) {
  const accountId = state.captchaAccountId;
  if (!accountId) return;
  invoke('captcha_input', { accountId, event }).catch(() => {});
}

function captchaPoint(ev) {
  const img = el('captcha-frame');
  const fallback = el('captcha-stage');
  const target = img && img.clientWidth > 0 ? img : fallback;
  if (!target) return { x: 0, y: 0 };
  const r = target.getBoundingClientRect();
  const m = state.captchaMeta || {};
  const dw = Number(m.deviceWidth) || r.width;
  const dh = Number(m.deviceHeight) || r.height;
  const sx = Number(m.scrollOffsetX) || 0;
  const sy = Number(m.scrollOffsetY) || 0;
  const x = ((ev.clientX - r.left) / Math.max(1, r.width)) * dw + sx;
  const y = ((ev.clientY - r.top) / Math.max(1, r.height)) * dh + sy;
  return { x: Math.max(0, Math.round(x)), y: Math.max(0, Math.round(y)) };
}

function captchaCodeFor(key) {
  if (/^[a-zA-Z]$/.test(key)) return 'Key' + key.toUpperCase();
  if (/^[0-9]$/.test(key)) return 'Digit' + key;
  const map = {
    ' ': 'Space',
    Enter: 'Enter',
    Backspace: 'Backspace',
    Tab: 'Tab',
    Escape: 'Escape',
    ArrowLeft: 'ArrowLeft',
    ArrowUp: 'ArrowUp',
    ArrowRight: 'ArrowRight',
    ArrowDown: 'ArrowDown',
    Delete: 'Delete',
    Home: 'Home',
    End: 'End'
  };
  return map[key] || '';
}

function captchaVk(key) {
  const map = {
    Enter: 13,
    Backspace: 8,
    Tab: 9,
    Escape: 27,
    ArrowLeft: 37,
    ArrowUp: 38,
    ArrowRight: 39,
    ArrowDown: 40,
    Delete: 46,
    Home: 36,
    End: 35
  };
  return map[key] || 0;
}

function startCaptchaPolling() {
  if (state.captchaPollTimer) clearInterval(state.captchaPollTimer);
  state.captchaPollTimer = setInterval(async () => {
    if (!state.captchaOpen || !state.captchaAccountId) return;
    const accountId = state.captchaAccountId;
    const acc = state.accounts.find((item) => item.id === accountId);
    if (!acc) return;
    try {
      const st = await invoke('captcha_status', { accountId });
      if (!state.captchaOpen || state.captchaAccountId !== accountId || !st) return;
      if (st.challenge) {
        state.captchaSeen = true;
        el('captcha-status').textContent = 'Пройдите проверку в окне выше.';
        el('btn-captcha-done').disabled = true;
      } else if (state.captchaSeen) {
        el('captcha-status').textContent = 'Проверка пройдена. Нажмите «Продолжить», затем отправьте запрос ещё раз.';
        el('btn-captcha-done').textContent = 'Продолжить';
        el('btn-captcha-done').disabled = false;
      }
    } catch {
      // Keep the current status if the browser is temporarily unavailable.
    }
  }, 2000);
}

function openCaptchaModal(accountId = null) {
  const modal = el('modal-captcha');
  if (!modal) return;
  const targetAccountId = accountId || activeAccount()?.id || null;
  const acc = state.accounts.find((item) => item.id === targetAccountId);
  if (!acc) return;

  const previousAccountId = state.captchaAccountId;
  const alreadyOpenForAccount = state.captchaOpen && previousAccountId === targetAccountId;
  if (state.captchaOpen && previousAccountId && previousAccountId !== targetAccountId) {
    invoke('captcha_view_stop', { accountId: previousAccountId }).catch(() => {});
  }

  state.captchaOpen = true;
  state.captchaAccountId = targetAccountId;
  if (!alreadyOpenForAccount) {
    state.captchaSeen = false;
    state.captchaMeta = null;
  }

  modal.classList.remove('hidden');
  el('captcha-placeholder').classList.remove('hidden');
  el('captcha-status').textContent = 'Подключение к проверке…';
  el('btn-captcha-done').textContent = state.captchaSeen ? 'Продолжить' : 'Готово';
  el('btn-captcha-done').disabled = !state.captchaSeen;

  if (!alreadyOpenForAccount) {
    invoke('captcha_view_start', { accountId: targetAccountId }).catch((err) => {
      el('captcha-status').textContent = String(err);
    });
  }
  startCaptchaPolling();
  setTimeout(() => el('captcha-stage')?.focus(), 250);
}

function closeCaptchaModal() {
  state.captchaOpen = false;
  if (state.captchaPollTimer) {
    clearInterval(state.captchaPollTimer);
    state.captchaPollTimer = null;
  }
  const modal = el('modal-captcha');
  if (modal) modal.classList.add('hidden');
  const img = el('captcha-frame');
  if (img) img.removeAttribute('src');
  el('captcha-placeholder').classList.remove('hidden');
  const accountId = state.captchaAccountId;
  state.captchaAccountId = null;
  if (accountId) invoke('captcha_view_stop', { accountId }).catch(() => {});
  el('btn-captcha-done').disabled = false;
  setTimeout(() => el('prompt-input')?.focus(), 60);
}

function wireCaptchaEvents() {
  const stage = el('captcha-stage');
  if (!stage) return;
  const sendMouse = (eventName, ev, buttons) => {
    const p = captchaPoint(ev);
    captchaSend({
      type: 'mouse',
      event: eventName,
      x: p.x,
      y: p.y,
      button: 'left',
      buttons,
      clickCount: 1
    });
  };
  stage.addEventListener('mousemove', (ev) => {
    const now = performance.now();
    if (now - (state.captchaMoveAt || 0) < 45) return;
    state.captchaMoveAt = now;
    const p = captchaPoint(ev);
    captchaSend({ type: 'mouse', event: 'mouseMoved', x: p.x, y: p.y, button: 'none', buttons: 0 });
  });
  stage.addEventListener('mousedown', (ev) => {
    if (ev.button !== 0) return;
    ev.preventDefault();
    stage.focus();
    sendMouse('mousePressed', ev, 1);
  });
  stage.addEventListener('mouseup', (ev) => {
    if (ev.button !== 0) return;
    ev.preventDefault();
    sendMouse('mouseReleased', ev, 0);
  });
  stage.addEventListener('wheel', (ev) => {
    ev.preventDefault();
    const p = captchaPoint(ev);
    captchaSend({ type: 'wheel', x: p.x, y: p.y, deltaX: ev.deltaX, deltaY: ev.deltaY });
  }, { passive: false });

  el('btn-captcha-close').onclick = closeCaptchaModal;
  el('btn-captcha-done').onclick = closeCaptchaModal;
  el('btn-captcha-reload').onclick = () => {
    captchaSend({ type: 'reload' });
    el('captcha-status').textContent = 'Страница перезагружается…';
    el('captcha-placeholder').classList.remove('hidden');
  };

  document.addEventListener('keydown', (ev) => {
    if (!state.captchaOpen) return;
    if (ev.key === 'Escape') {
      ev.preventDefault();
      closeCaptchaModal();
      return;
    }
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return;
    const key = ev.key;
    if (key.length !== 1 && !captchaVk(key)) return;
    ev.preventDefault();
    if (key.length === 1 && key.charCodeAt(0) > 127) {
      captchaSend({ type: 'text', text: key });
      return;
    }
    const code = captchaCodeFor(key);
    const vk = key.length === 1 ? key.toUpperCase().charCodeAt(0) : captchaVk(key);
    captchaSend({ type: 'key', event: 'keyDown', key, code, vk });
    if (key.length === 1) {
      captchaSend({ type: 'key', event: 'char', key, code, vk, text: key });
    }
    captchaSend({ type: 'key', event: 'keyUp', key, code, vk });
  }, true);
}

/**
 * Заставка запуска: логотип рисуется, потом плавно уходит, открывая приложение.
 *
 * Заставка ждёт и готовности данных, и окончания отрисовки логотипа, чтобы
 * знак всегда был дорисован целиком.
 */
const SPLASH_MIN_VISIBLE_MS = 1250;
const SPLASH_MAX_WAIT_MS = 3200;
const splashStartedAt = Date.now();
let splashAppReady = false;
let splashAnimDone = false;

function maybeHideSplash() {
  const splash = el('splash');
  if (!splash || splash.dataset.hidden === '1') return;
  if (!splashAppReady) return;
  if (!splashAnimDone && Date.now() - splashStartedAt < SPLASH_MAX_WAIT_MS) return;

  splash.dataset.hidden = '1';
  const delay = Math.max(0, SPLASH_MIN_VISIBLE_MS - (Date.now() - splashStartedAt));
  setTimeout(() => {
    splash.classList.add('is-hidden');
    setTimeout(() => splash.remove(), 600);
  }, delay);
}

function hideSplash() {
  splashAppReady = true;
  maybeHideSplash();
}

/** Следит за окончанием отрисовки логотипа в заставке. */
function watchSplashAnimation() {
  const path = document.querySelector('.splash-logo-path');
  if (!path) {
    splashAnimDone = true;
    return;
  }
  path.addEventListener('animationend', () => {
    splashAnimDone = true;
    maybeHideSplash();
  }, { once: true });
  // Страховка: если анимация отклюлена (prefers-reduced-motion), события не будет.
  setTimeout(() => {
    splashAnimDone = true;
    maybeHideSplash();
  }, SPLASH_MAX_WAIT_MS);
}

async function init() {
  initTheme();
  initAsciiBackground();
  startPlaceholderCycle();
  wireEvents();
  wireCaptchaEvents();
  watchSplashAnimation();

  await listen('chat:stream', ({ payload }) => {
    if (!payload || payload.chatId !== state.streamingChatId) return;
    if (payload.kind === 'stage') {
      state.streamStage = payload.stage || '';
      renderComposer();
    } else if (payload.kind === 'usage' && payload.usage) {
      applyUsage(payload.usage);
    } else if (payload.kind === 'thinking') {
      state.streamTargetThinking += payload.delta || '';
      markUsageStarted();
      ensureStreamAnimation();
    } else if (payload.kind === 'content') {
      state.streamTargetContent += payload.delta || '';
      markUsageStarted();
      ensureStreamAnimation();
    }
  });

  await listen('chat:title', ({ payload }) => {
    if (!payload || !payload.chatId || !payload.title) return;
    const chat = state.data.chats.find((c) => c.id === payload.chatId);
    if (!chat) return;
    chat.title = payload.title;
    renderSidebar();
    if (state.data.activeChatId === payload.chatId) renderTopbar();
  });

  await listen('chat:created', ({ payload }) => {
    if (!payload || !payload.id) return;
    if (!state.data.chats.some((c) => c.id === payload.id)) {
      const pIdx = payload.parentChatId
        ? state.data.chats.findIndex((c) => c.id === payload.parentChatId)
        : -1;
      if (pIdx !== -1) state.data.chats.splice(pIdx + 1, 0, payload);
      else state.data.chats.unshift(payload);
      renderSidebar();
    }
  });

  await listen('chat:updated', ({ payload }) => {
    if (!payload || !payload.id) return;
    const idx = state.data.chats.findIndex((c) => c.id === payload.id);
    if (idx !== -1) {
      state.data.chats[idx] = payload;
    } else {
      state.data.chats.unshift(payload);
    }
    renderSidebar();
    if (state.data.activeChatId === payload.id) {
      renderTopbar();
      renderMessages();
    }
  });

  await listen('browser:status', ({ payload }) => {
    if (!payload || payload.accountId !== state.data.activeAccountId) return;
    state.browserStatus = payload;
    renderSidebar();
  });

  await listen('captcha:frame', ({ payload }) => {
    if (!payload || !state.captchaOpen) return;
    const img = el('captcha-frame');
    if (!img) return;
    if (payload.metadata) state.captchaMeta = payload.metadata;
    if (payload.data) {
      img.src = 'data:image/jpeg;base64,' + payload.data;
      el('captcha-placeholder').classList.add('hidden');
    }
  });

  await listen('captcha:stop', () => {
    if (!state.captchaOpen) return;
    el('captcha-status').textContent = 'Окно проверки остановлено.';
  });

  await listen('chat:captcha', ({ payload }) => {
    const chat = state.data.chats.find((item) => item.id === payload?.chatId);
    openCaptchaModal(chat?.accountId || activeAccount()?.id || null);
  });

  const boot = await invoke('app_bootstrap');
  state.accounts = boot.accounts || [];
  state.data = boot.data || state.data;
  state.browserStatus = boot.browserStatus || null;
  for (const c of state.data.chats || []) {
    if (c.workspaceDir) rememberWorkspace(c.workspaceDir);
  }
  renderAll();
  hideSplash();

  setInterval(() => {
    if (state.browserStatus?.running || state.streamingChatId) refreshStatus();
  }, 20000);
}

init().catch((err) => {
  console.error('Не удалось запустить приложение:', err);
  hideSplash();
});
