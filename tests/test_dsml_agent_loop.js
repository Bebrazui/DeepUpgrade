/*
 * Интеграционный тест агентского цикла с DSML-вызовами.
 *
 * Воспроизводит цикл из client/ui/app.js (шаг агента -> разбор вызовов ->
 * выполнение -> [TOOL OUTPUT] -> следующий шаг) на настоящем коде парсера
 * и с настоящим боевым payload DeepSeek из логов.
 *
 * Само выполнение инструментов живёт в Rust (agent::execute_tool) и покрыто
 * cargo test; здесь проверяется протокол: распознавание -> аргументы ->
 * результат -> продолжение цикла.
 */

const assert = require('assert');
const fs = require('fs');
const path = require('path');

const dsml = require(path.resolve(__dirname, '..', 'client', 'ui', 'dsml.js'));

function loadAppParser() {
  const source = fs.readFileSync(
    path.resolve(__dirname, '..', 'client', 'ui', 'app.js'),
    'utf8'
  );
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
      ' ALLOWED_AGENT_TOOLS, extractToolCalls, extractToolCall, hasUnparsedDsml, stripToolBlocks' +
      '};'
  );
  fn(module, global.window, global.document);
  return module.exports;
}

global.window = { DeepUpgradeDsml: dsml };
global.document = { createElement: () => ({}) };
const app = loadAppParser();

const failures = [];
function check(name, condition, detail) {
  if (condition) {
    console.log(`  PASS  ${name}`);
  } else {
    failures.push(name);
    console.log(`  FAIL  ${name}${detail ? '  -> ' + detail : ''}`);
  }
}

/* ------------------------------------------------------------------ */
/* Фейковый исполнитель инструментов (как execute_agent_tool в Rust)    */
/* ------------------------------------------------------------------ */

function makeExecutor(files) {
  const calls = [];
  return {
    calls,
    async execute(tool, args) {
      calls.push({ tool, args });
      if (tool === 'read') {
        const content = files[args.path] !== undefined ? files[args.path] : '(нет такого файла)';
        const lines = content.split('\n');
        const offset = args.offset || 1;
        const limit = args.limit || lines.length;
        const slice = lines.slice(offset - 1, offset - 1 + limit).join('\n');
        return {
          ok: true,
          tool,
          outputForModel: `TOOL=${tool} STATUS=OK\n${slice}`
        };
      }
      return { ok: true, tool, outputForModel: `TOOL=${tool} STATUS=OK` };
    }
  };
}

/* ------------------------------------------------------------------ */
/* Цикл агента (по образцу client/ui/app.js)                            */
/* ------------------------------------------------------------------ */

async function runAgentLoop(answers, executor, maxSteps = 8) {
  const sent = [];
  const events = [];
  let outgoingText = 'старт';
  let outgoingHidden = false;

  for (let step = 0; step < maxSteps; step += 1) {
    sent.push({ text: outgoingText, hidden: outgoingHidden });

    // Ответ модели.
    const answer = answers.shift();
    if (answer === undefined) break;

    const toolCalls = app.extractToolCalls(answer);
    if (!toolCalls.length) {
      if (app.hasUnparsedDsml(answer)) events.push({ type: 'unparsed-dsml' });
      events.push({ type: 'final', answer });
      break;
    }

    const toolOutputs = [];
    for (const toolCall of toolCalls) {
      const result = await executor.execute(toolCall.tool, toolCall.args);
      events.push({ type: 'tool', tool: toolCall.tool, args: toolCall.args });
      toolOutputs.push(result.outputForModel);
    }
    outgoingText = '[TOOL OUTPUT]\n' + toolOutputs.join('\n\n');
    outgoingHidden = true;
  }

  return { sent, events };
}

/* ------------------------------------------------------------------ */

async function main() {

console.log('агентский цикл с DSML-вызовом read');
{
  // Реальный payload из логов: ответ модели целиком состоял из вызова read.
  const dsmlAnswer =
    '<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name="json:tool">\n' +
    '{"tool":"read","path":"README.md","offset":1,"limit":120}\n' +
    '</｜｜DSML｜｜ parameter>\n</｜｜DSML｜｜ invoke>\n</｜｜DSML｜｜ calls>';

  const executor = makeExecutor({ 'README.md': 'Первая строка\nВторая строка\nТретья строка' });
  const { sent, events } = await runAgentLoop(
    [dsmlAnswer, 'Готово, файл прочитан.'],
    executor
  );

  check('инструмент выполнен один раз', executor.calls.length === 1, JSON.stringify(executor.calls));
  check('вызван read', executor.calls[0] && executor.calls[0].tool === 'read');
  check(
    'аргументы дошли до исполнителя',
    executor.calls[0] && executor.calls[0].args.path === 'README.md' &&
      executor.calls[0].args.offset === 1 && executor.calls[0].args.limit === 120,
    JSON.stringify(executor.calls[0])
  );
  check('разметка не показана как текст', app.stripToolBlocks(dsmlAnswer, false) === '');

  check('цикл сделал два шага', sent.length === 2, JSON.stringify(sent.map((s) => s.text)));
  check(
    'результат передан модели в [TOOL OUTPUT]',
    sent[1] && sent[1].text.startsWith('[TOOL OUTPUT]\n') &&
      sent[1].text.includes('Первая строка'),
    sent[1] && sent[1].text
  );
  check('ответ модели скрыт от пользователя', sent[1] && sent[1].hidden === true);
  check('после инструмента есть финальный ответ', events.some((e) => e.type === 'final'));
  check('ошибки разбора нет', !events.some((e) => e.type === 'unparsed-dsml'));
}

console.log('несколько вызовов в одном ответе');
{
  const answer =
    '<|DSML||calls>' +
    '<|DSML||invoke name="read"><|DSML||parameter name="path">a.md</|DSML||parameter></|DSML||invoke>' +
    '<|DSML||invoke name="read"><|DSML||parameter name="path">b.md</|DSML||parameter></|DSML||invoke>' +
    '</|DSML||calls>';

  const executor = makeExecutor({ 'a.md': 'A', 'b.md': 'B' });
  const { sent, events } = await runAgentLoop([answer, 'Готово.'], executor);

  check('выполнено два инструмента', executor.calls.length === 2, JSON.stringify(executor.calls));
  check('порядок сохранён', executor.calls[0].args.path === 'a.md' && executor.calls[1].args.path === 'b.md');
  check(
    'оба результата в одном сообщении модели',
    sent[1].text.includes('A') && sent[1].text.includes('B'),
    sent[1].text
  );
  check('цикл продолжился до финального ответа', events.some((e) => e.type === 'final'));
}

console.log('нераспознанная разметка не превращается в пустой успешный ответ');
{
  // Модель вернула вызов, но разобрать его невозможно (битый JSON внутри).
  const broken = '<|DSML||invoke name="json:tool">{это не json}</|DSML||invoke>';
  const executor = makeExecutor({});
  const { sent, events } = await runAgentLoop([broken], executor);

  check('инструмент не выполнялся', executor.calls.length === 0);
  check('цикл не крутился дальше', sent.length === 1, JSON.stringify(sent));
  check('разметка помечена как нераспознанная', events.some((e) => e.type === 'unparsed-dsml'));
}

console.log('старый формат ```json:tool по-прежнему работает в цикле');
{
  const answer = 'Сейчас прочитаю.\n```json:tool\n{"tool":"read","path":"a.md","offset":1,"limit":5}\n```';
  const executor = makeExecutor({ 'a.md': 'X' });
  const { sent, events } = await runAgentLoop([answer, 'Готово.'], executor);

  check('инструмент выполнен', executor.calls.length === 1 && executor.calls[0].tool === 'read');
  check('разметка скрыта', app.stripToolBlocks(answer, false) === 'Сейчас прочитаю.');
  check('результат вернулся модели', sent[1].text.startsWith('[TOOL OUTPUT]\n'));
  check('цикл дошёл до финала', events.some((e) => e.type === 'final'));
}

}

main().then(() => {
  if (failures.length > 0) {
    console.error(`\n${failures.length} check(s) failed: ${failures.join(', ')}`);
    process.exit(1);
  }
  console.log('\nAll DSML agent loop checks passed.');
});
