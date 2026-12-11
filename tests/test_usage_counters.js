/**
 * Тесты счётчиков хода: кольцо контекстного окна в шапке и скорость генерации.
 *
 * Проверяется реальный код client/ui/app.js (срез функций счётчиков):
 *  - точная скорость по output_tokens / elapsed_ms;
 *  - живая оценка скорости и заполненности кольца во время генерации;
 *  - калибровка размера контекстного окна между ходами;
 *  - в индикаторе нет расхода токенов за ход.
 */

const assert = require('assert');
const fs = require('fs');
const path = require('path');

const APP_PATH = path.resolve(__dirname, '..', 'client', 'ui', 'app.js');

const failures = [];
function check(name, condition, detail) {
  if (condition) {
    console.log(`  PASS  ${name}`);
  } else {
    failures.push(name);
    console.log(`  FAIL  ${name}${detail ? '  -> ' + detail : ''}`);
  }
}

function eq(name, actual, expected) {
  check(
    name,
    JSON.stringify(actual) === JSON.stringify(expected),
    `got ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)}`
  );
}

/* ------------------------------------------------------------------ */
/* Загрузка реального кода app.js (срез функций счётчиков)             */
/* ------------------------------------------------------------------ */

function makeNode() {
  return {
    style: {},
    textContent: '',
    title: '',
    classList: {
      classes: new Set(),
      toggle(name, on) {
        if (on) this.classes.add(name);
        else this.classes.delete(name);
      },
      contains(name) {
        return this.classes.has(name);
      }
    },
    querySelector(sel) {
      if (!this._children) this._children = new Map();
      if (!this._children.has(sel)) this._children.set(sel, makeNode());
      return this._children.get(sel);
    }
  };
}

function loadUsageModule() {
  const source = fs.readFileSync(APP_PATH, 'utf8');
  const start = source.indexOf('const USAGE_RING_CIRCUMFERENCE');
  const end = source.indexOf('function renderComposer() {');
  if (start === -1 || end === -1 || end <= start) {
    throw new Error('Could not find the usage slice in app.js');
  }
  const code = source.slice(start, end);

  const root = makeNode();
  const state = {
    usage: null,
    contextCalib: null,
    usageTimer: null,
    streamingChatId: null,
    streamTargetContent: '',
    streamTargetThinking: ''
  };
  let clock = 1000;
  const performance = { now: () => clock };
  const stored = new Map();
  const localStorage = {
    getItem: (k) => (stored.has(k) ? stored.get(k) : null),
    setItem: (k, v) => stored.set(k, v)
  };
  const saveJsonStore = (key, val) => stored.set(key, JSON.stringify(val));
  const el = () => root;

  const module = { exports: {} };
  const fn = new Function(
    'module',
    'state',
    'el',
    'saveJsonStore',
    'performance',
    'CONTEXT_CALIB_KEY',
    code +
      '\nmodule.exports = {' +
      ' USAGE_RING_CIRCUMFERENCE, applyUsage, updateLiveUsage, renderUsage,' +
      ' markUsageStarted, ensureUsageState, freezeUsage, formatUsagePercent' +
      '};'
  );
  fn(module, state, el, saveJsonStore, performance, 'deepupgrade.contextCalib');

  return { api: module.exports, state, root, performance, clock: () => clock, setClock: (v) => { clock = v; } };
}

/* ------------------------------------------------------------------ */

const { api, state, root, performance, setClock } = loadUsageModule();

/* 1. Точная скорость по данным Rust */
console.log('точная скорость по usage_breakdown');
{
  api.applyUsage({
    tokenUsage: 2405,
    inputTokens: 2304,
    outputTokens: 100,
    contextProgress: 0.3412,
    elapsedMs: 2000
  });

  eq('скорость считается по выходным токенам', Math.round(state.usage.speed), 50);
  check('скорость помечена как точная', state.usage.speedExact === true);
  eq('заполненность контекста точная', api.formatUsagePercent(state.usage.progress), '34%');

  const ring = root.querySelector('.usage-ring-fill');
  const expectedOffset = api.USAGE_RING_CIRCUMFERENCE * (1 - 0.3412);
  check(
    'кольцо заполнено по доле контекста',
    Math.abs(parseFloat(ring.style.strokeDashoffset) - expectedOffset) < 1e-6,
    `got ${ring.style.strokeDashoffset}, expected ${expectedOffset}`
  );
  eq('подпись контекста', root.querySelector('.usage-context').textContent, '34%');
  eq('подпись скорости', root.querySelector('.usage-speed').textContent, '50 ток/с');
}

/* 2. Расход токенов за ход в индикаторе не показывается */
console.log('в индикаторе нет расхода токенов за ход');
{
  const text = [
    root.querySelector('.usage-context').textContent,
    root.querySelector('.usage-speed').textContent
  ].join(' ');
  check('нет отдельного счётчика токенов', !/\d[\d\s\u00a0]*\s*ток(?!\/с)/.test(text), text);
}

/* 3. Калибровка контекстного окна */
console.log('калибровка окна контекста');
{
  const calib = state.contextCalib;
  check('окно запомнено', !!calib && calib.window > 0, JSON.stringify(calib));
  // 2405 токенов при 34.12% контекста → окно ≈ 7050 токенов.
  check(
    'окно восстановлено по доле контекста',
    Math.abs(calib.window - 2405 / 0.3412) < 1,
    JSON.stringify(calib)
  );
  check('база контекста без выходных токенов', Math.abs(calib.base - 2305) < 1, String(calib.base));
}

/* 4. Живая оценка во время генерации */
console.log('живая оценка во время генерации');
{
  // Новый ход: счётчики сбрасываются.
  state.usage = null;
  api.ensureUsageState();
  state.streamingChatId = 'chat-1';
  state.streamTargetContent = 'а'.repeat(600);
  state.streamTargetThinking = '';

  setClock(2000);
  api.markUsageStarted();
  setClock(3000); // прошла секунда
  api.updateLiveUsage();

  check('живая скорость посчитана', state.usage.liveSpeed > 0, String(state.usage.liveSpeed));
  check('живые токены посчитаны', state.usage.liveTokens > 0, String(state.usage.liveTokens));

  // Кольцо заполняется по калибровке предыдущего хода.
  check('кольцо заполняется в процессе', state.usage.progress > 0, String(state.usage.progress));
  api.renderUsage();
  const liveFill = parseFloat(root.querySelector('.usage-ring-fill').style.strokeDashoffset);
  const expectedLive = api.USAGE_RING_CIRCUMFERENCE * (1 - state.usage.progress);
  check(
    'кольцо отрисовано по живой оценке',
    Math.abs(liveFill - expectedLive) < 1e-6,
    `got ${liveFill}, expected ${expectedLive}`
  );
}

/* 5. Заморозка скорости в конце хода */
console.log('скорость фиксируется в конце хода');
{
  setClock(5000);
  api.freezeUsage();
  const frozen = state.usage.liveSpeed;
  setClock(9000); // время идёт, а скорость уже не должна падать
  api.updateLiveUsage();
  check('скорость не пересчитывается после конца хода', state.usage.liveSpeed === frozen);
}

/* 6. Точные данные Rust имеют приоритет над оценкой */
console.log('точные данные важнее оценки');
{
  api.applyUsage({
    tokenUsage: 3000,
    inputTokens: 2800,
    outputTokens: 200,
    contextProgress: 0.5,
    elapsedMs: 4000
  });
  eq('скорость обновлена точно', Math.round(state.usage.speed), 50);
  eq('подпись скорости точная', root.querySelector('.usage-speed').textContent, '50 ток/с');
  eq('подпись контекста точная', root.querySelector('.usage-context').textContent, '50%');
}

console.log('');
if (failures.length) {
  console.log(`${failures.length} check(s) failed: ${failures.join(', ')}`);
  process.exit(1);
}
console.log('All usage counter checks passed.');
