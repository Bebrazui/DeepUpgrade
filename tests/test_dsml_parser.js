/*
 * Тесты DSML-парсера клиента.
 *
 * Проверяются:
 *   - реальный payload, который DeepSeek прислал в проде (см. логи
 *     ~/.deepupgrade-web/logs/send-last.log): полноширинные разделители,
 *     `invoke name="json:tool"` и JSON внутри;
 *   - все варианты написания тегов, которые встречаются у модели;
 *   - несколько вызовов в одном блоке;
 *   - потоковый режим: недописанная разметка не показывается как текст;
 *   - нераспознанная разметка помечается, а не теряется молча;
 *   - старый формат ```json:tool и ```json продолжает работать.
 */

const assert = require('assert');
const fs = require('fs');
const path = require('path');

const DSML_PATH = path.resolve(__dirname, '..', 'client', 'ui', 'dsml.js');
const APP_PATH = path.resolve(__dirname, '..', 'client', 'ui', 'app.js');

const dsml = require(DSML_PATH);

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
/* Загрузка реального кода app.js (срез функций парсера)                 */
/* ------------------------------------------------------------------ */

function loadAppParser() {
  const source = fs.readFileSync(APP_PATH, 'utf8');
  const start = source.indexOf('const ALLOWED_AGENT_TOOLS');
  const end = source.indexOf('function buildToolGroupNode');
  if (start === -1 || end === -1 || end <= start) {
    throw new Error('Could not find the parser slice in app.js');
  }
  const code = source.slice(start, end);
  const module = { exports: {} };
  const fn = new Function(
    'module',
    'window',
    'document',
    code +
      '\nmodule.exports = {' +
      ' ALLOWED_AGENT_TOOLS, extractToolCall, extractToolCalls, stripToolBlocks' +
      '};'
  );
  fn(module, global.window, global.document);
  return module.exports;
}

global.window = { DeepUpgradeDsml: dsml };
global.document = { createElement: () => ({}) };
const app = loadAppParser();

/* ------------------------------------------------------------------ */
/* 1. Боевой payload из лога                                            */
/* ------------------------------------------------------------------ */

console.log('боевой payload (полноширинные разделители, json:tool)');
{
  // Точно как в ~/.deepupgrade-web/logs/send-last.log: ответ DeepSeek целиком
  // состоял из DSML-вызова read.
  const real = '\n\n<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name="json:tool">\n' +
    '{"tool":"read","path":"README.md","offset":1,"limit":120}\n' +
    '</｜｜DSML｜｜ parameter>\n</｜｜DSML｜｜ invoke>\n</｜｜DSML｜｜ calls>';

  const parsed = dsml.parseToolCalls(real, app.ALLOWED_AGENT_TOOLS);
  check('разметка обнаружена', parsed.hasMarkup === true);
  check('вызов распознан', parsed.calls.length === 1, JSON.stringify(parsed.calls));
  eq('инструмент', parsed.calls[0] && parsed.calls[0].tool, 'read');
  eq('аргументы', parsed.calls[0] && parsed.calls[0].args, {
    path: 'README.md',
    offset: 1,
    limit: 120
  });
  check('блок закрыт', parsed.complete === true);

  const call = app.extractToolCall(real);
  check('extractToolCall отдаёт тот же вызов', !!call && call.tool === 'read', JSON.stringify(call));
  eq('аргументы extractToolCall', call && call.args, {
    path: 'README.md',
    offset: 1,
    limit: 120
  });

  eq('разметка убрана из текста', app.stripToolBlocks(real, false), '');
}

/* ------------------------------------------------------------------ */
/* 2. Варианты написания тегов                                          */
/* ------------------------------------------------------------------ */

const variants = [
  ['ASCII двойные', '<|DSML||calls><|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke></|DSML||calls>'],
  ['ASCII одинарные', '<|DSML|calls><|DSML|invoke name="read"><|DSML|parameter name="path">a.md</|DSML|parameter></|DSML|invoke></|DSML|calls>'],
  ['полноширинные одинарные', '<｜DSML｜calls><｜DSML｜invoke name="read"><｜DSML｜parameter name="path">a.md</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜calls>'],
  ['с пробелами', '< | | DSML | | calls>\n< | | DSML | | invoke name="read">\n< | | DSML | | parameter name="path">a.md< / | | DSML | | parameter>\n</ | | DSML | | invoke>\n</ | | DSML | | calls>'],
  ['function_calls', '<|DSML||function_calls><|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke></|DSML||function_calls>'],
  ['tool_calls', '<|DSML||tool_calls><|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke></|DSML||tool_calls>'],
  ['без контейнера', '<|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke>'],
  ['json:tool в контейнере', '<|DSML||calls><|DSML||invoke name="json:tool">{"tool":"read","path":"a.md"}</|DSML||invoke></|DSML||calls>']
];

console.log('варианты написания тегов');
for (const [name, text] of variants) {
  const parsed = dsml.parseToolCalls(text, app.ALLOWED_AGENT_TOOLS);
  check(
    name,
    parsed.calls.length === 1 && parsed.calls[0].tool === 'read' && parsed.calls[0].args.path === 'a.md',
    JSON.stringify(parsed)
  );
}

/* ------------------------------------------------------------------ */
/* 3. Аргументы: типы, string="true", вложенный args                    */
/* ------------------------------------------------------------------ */

console.log('аргументы');
{
  const text = '<|DSML||invoke name="write">' +
    '<|DSML||parameter name="path">/tmp/a.txt</|DSML||parameter>' +
    '<|DSML||parameter name="offset">3</|DSML||parameter>' +
    '<|DSML||parameter name="limit">10</|DSML||parameter>' +
    '<|DSML||parameter name="flag">true</|DSML||parameter>' +
    '<|DSML||parameter name="code" string="true">ls -la &amp;&amp; echo "hi"</|DSML||parameter>' +
    '</|DSML||invoke>';

  const call = dsml.parseToolCall(text, app.ALLOWED_AGENT_TOOLS);
  check('вызов разобран', !!call, JSON.stringify(call));
  eq('числа и булевы типизированы', call && call.args.offset, 3);
  eq('лимит', call && call.args.limit, 10);
  eq('булево', call && call.args.flag, true);
  eq('string="true" остаётся строкой', call && call.args.code, 'ls -la &amp;&amp; echo "hi"');
  eq('путь', call && call.args.path, '/tmp/a.txt');
}

{
  const nested = '<|DSML||invoke name="json:tool">{"tool":"read","args":{"path":"x.md","limit":5}}</|DSML||invoke>';
  const call = dsml.parseToolCall(nested, app.ALLOWED_AGENT_TOOLS);
  eq('вложенный args разобран', call && call.args, { path: 'x.md', limit: 5 });
}

/* ------------------------------------------------------------------ */
/* 4. Несколько вызовов в одном блоке                                   */
/* ------------------------------------------------------------------ */

console.log('несколько вызовов в одном блоке');
{
  const text = '<|DSML||calls>' +
    '<|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke>' +
    '<|DSML||invoke name="read"><|DSML||parameter name="path">b.md</|DSML||parameter></|DSML||invoke>' +
    '<|DSML||invoke name="glob"><|DSML||parameter name="pattern">*.rs</|DSML||parameter></|DSML||invoke>' +
    '</|DSML||calls>';

  const parsed = dsml.parseToolCalls(text, app.ALLOWED_AGENT_TOOLS);
  check('три вызова', parsed.calls.length === 3, JSON.stringify(parsed.calls));
  eq('порядок и аргументы', parsed.calls.map((c) => c.args.path || c.args.pattern), ['a.md', 'b.md', '*.rs']);

  const calls = app.extractToolCalls(text);
  check('extractToolCalls отдаёт все вызовы', calls.length === 3, JSON.stringify(calls));
}

/* ------------------------------------------------------------------ */
/* 5. Потоковый режим                                                   */
/* ------------------------------------------------------------------ */

console.log('потоковый режим');
{
  const partial = '<|DSML||calls>\n<|DSML||invoke name="read">\n<|DSML||parameter name="path">RE';
  const stripped = app.stripToolBlocks(partial, true);
  eq('недописанный блок не показывается', stripped, '');
  check('блок считается незакрытым', dsml.parseToolCalls(partial, app.ALLOWED_AGENT_TOOLS).complete === false);
  check('недописанный блок не даёт вызова', dsml.parseToolCalls(partial, app.ALLOWED_AGENT_TOOLS).calls.length === 0);

  const tail = 'Готово. <|DSML';
  eq('хвост тега не показывается', app.stripToolBlocks(tail, true), 'Готово.');
  eq('полный текст показывается', app.stripToolBlocks('Готово.', true), 'Готово.');
}

{
  const complete = '<|DSML||calls><|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke></|DSML||calls>';
  eq('закрытый блок убирается и в стриме', app.stripToolBlocks(complete, true), '');
  eq('закрытый блок убирается и после стрима', app.stripToolBlocks(complete, false), '');
}

{
  const withText = 'Сначала текст.\n\n' +
    '<|DSML||calls><|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke></|DSML||calls>';
  eq('текст вокруг разметки сохраняется', app.stripToolBlocks(withText, false), 'Сначала текст.');
}

/* ------------------------------------------------------------------ */
/* 6. Нераспознанная разметка                                           */
/* ------------------------------------------------------------------ */

console.log('нераспознанная разметка');
{
  const broken = '<|DSML||calls><|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke>';
  const parsed = dsml.parseToolCalls(broken, app.ALLOWED_AGENT_TOOLS);
  check('разметка видна', parsed.hasMarkup === true);
  check('блок не закрыт', parsed.complete === false);

  const unknownTool = '<|DSML||invoke name="definitely_not_a_tool"><|DSML||parameter name="x">1</|DSML||parameter></|DSML||invoke>';
  const unknown = dsml.parseToolCalls(unknownTool, app.ALLOWED_AGENT_TOOLS);
  check('неизвестный инструмент не выдан', unknown.calls.length === 0);
  eq('неизвестный инструмент назван', unknown.unknownTools, ['definitely_not_a_tool']);
}

/* ------------------------------------------------------------------ */
/* 7. Старый формат продолжает работать                                 */
/* ------------------------------------------------------------------ */

console.log('старый формат ```json:tool и ```json');
{
  const fenced = 'Сделаю.\n```json:tool\n{"tool":"read","path":"README.md","offset":1,"limit":120}\n```';
  const call = app.extractToolCall(fenced);
  check('json:tool распознан', !!call && call.tool === 'read', JSON.stringify(call));
  eq('аргументы json:tool', call && call.args, { path: 'README.md', offset: 1, limit: 120 });
  eq('блок скрыт из текста', app.stripToolBlocks(fenced, false), 'Сделаю.');

  const generic = '```json\n{"tool":"write","path":"a.txt","content":"x"}\n```';
  const genericCall = app.extractToolCall(generic);
  check('json распознан', !!genericCall && genericCall.tool === 'write', JSON.stringify(genericCall));
  eq('блок json скрыт', app.stripToolBlocks(generic, false), '');

  const plainJson = '```json\n{"a":1}\n```';
  check('обычный json не считается вызовом', app.extractToolCall(plainJson) === null);
  eq('обычный json остаётся в тексте', app.stripToolBlocks(plainJson, false), plainJson);
}

/* ------------------------------------------------------------------ */

if (failures.length > 0) {
  console.error(`\n${failures.length} check(s) failed: ${failures.join(', ')}`);
  process.exit(1);
}
console.log('\nAll DSML parser checks passed.');
