/**
 * Тесты фидбека и перегенерации.
 *
 * Проверяется реальный код client/ui/app.js:
 *  - оценка (лайк/дизлайк) превращается в подсказку для следующего запроса;
 *  - подсказка действует ровно на один запрос;
 *  - для перегенерации находится исходный запрос пользователя.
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
/* Загрузка реального кода app.js (срез функций фидбека)               */
/* ------------------------------------------------------------------ */

function loadFeedbackModule() {
  const source = fs.readFileSync(APP_PATH, 'utf8');
  const start = source.indexOf('function setFeedback');
  const end = source.indexOf('const TOOL_ICONS');
  if (start === -1 || end === -1 || end <= start) {
    throw new Error('Could not find the feedback slice in app.js');
  }
  const feedbackCode = source.slice(start, end);

  const startRegen = source.indexOf('function findRegenerationRequest');
  const endRegen = source.indexOf('async function sendPromptText');
  if (startRegen === -1 || endRegen === -1 || endRegen <= startRegen) {
    throw new Error('Could not find the regeneration slice in app.js');
  }
  const regenCode = source.slice(startRegen, endRegen);

  const state = { feedback: {} };
  const stored = new Map();
  const saveJsonStore = (key, val) => stored.set(key, JSON.stringify(val));
  const renderMessages = () => {};

  const module = { exports: {} };
  const fn = new Function(
    'module',
    'state',
    'saveJsonStore',
    'renderMessages',
    'activeChat',
    'sendPromptText',
    'FEEDBACK_KEY',
    feedbackCode +
      regenCode +
      '\nmodule.exports = {' +
      ' setFeedback, feedbackInstruction, feedbackHintForChat, markFeedbackApplied,' +
      ' FEEDBACK_REASON_HINTS, findRegenerationRequest' +
      '};'
  );
  fn(module, state, saveJsonStore, renderMessages, () => null, async () => {}, 'deepupgrade.feedback');

  return { api: module.exports, state };
}

/* ------------------------------------------------------------------ */

const { api, state } = loadFeedbackModule();

/* 1. Лайк даёт подсказку «сохрани стиль» */
console.log('лайк влияет на следующий запрос');
{
  const chat = {
    messages: [
      { id: 'u1', role: 'user', content: 'вопрос' },
      { id: 'a1', role: 'assistant', content: 'ответ' }
    ]
  };
  api.setFeedback('a1', 'up');
  const hint = api.feedbackHintForChat(chat);
  check('подсказка найдена', !!hint, JSON.stringify(hint));
  check('подсказка просит сохранить стиль', /сохрани/i.test(hint.hint), hint.hint);
  check('подсказка адресована модели', hint.hint.startsWith('[Оценка прошлого ответа]'), hint.hint);
}

/* 2. Дизлайк с причиной даёт конкретную инструкцию */
console.log('дизлайк с причиной влияет на следующий запрос');
{
  const chat = {
    messages: [
      { id: 'u1', role: 'user', content: 'вопрос' },
      { id: 'a1', role: 'assistant', content: 'ответ' }
    ]
  };
  api.setFeedback('a1', 'down', 'Неполный ответ');
  const hint = api.feedbackHintForChat(chat);
  check('подсказка найдена', !!hint);
  check('учитывает причину', /законченный ответ/i.test(hint.hint), hint.hint);

  api.setFeedback('a1', 'down', 'Слишком длинно');
  const hint2 = api.feedbackHintForChat(chat);
  check('другая причина даёт другую подсказку', /сократи/i.test(hint2.hint), hint2.hint);

  api.setFeedback('a1', 'down');
  const hint3 = api.feedbackHintForChat(chat);
  check('без причины подсказка общая', /неудовлетворительный/i.test(hint3.hint), hint3.hint);
}

/* 3. Подсказка действует только на один запрос */
console.log('оценка действует ровно на один следующий запрос');
{
  const chat = {
    messages: [
      { id: 'u1', role: 'user', content: 'вопрос' },
      { id: 'a1', role: 'assistant', content: 'ответ' }
    ]
  };
  api.setFeedback('a1', 'down', 'Неточно');
  const first = api.feedbackHintForChat(chat);
  check('подсказка есть', !!first);
  api.markFeedbackApplied('a1');
  const second = api.feedbackHintForChat(chat);
  check('повторно подсказка не выдаётся', !second, JSON.stringify(second));
  check('оценка осталась в интерфейсе', !!state.feedback.a1, JSON.stringify(state.feedback));
}

/* 4. Используется последняя оценка в чате */
console.log('берётся последняя оценка в чате');
{
  const chat = {
    messages: [
      { id: 'u1', role: 'user', content: 'вопрос' },
      { id: 'a1', role: 'assistant', content: 'ответ 1' },
      { id: 'u2', role: 'user', content: 'ещё вопрос' },
      { id: 'a2', role: 'assistant', content: 'ответ 2' }
    ]
  };
  api.setFeedback('a1', 'up');
  api.setFeedback('a2', 'down', 'Не по теме');
  const hint = api.feedbackHintForChat(chat);
  check('выбрана последняя оценка', /строго на заданный вопрос/i.test(hint.hint), hint.hint);
  eq('адресат — последний ответ', hint.msgId, 'a2');
}

/* 5. Перегенерация находит исходный запрос */
console.log('перегенерация использует исходный запрос');
{
  const chat = {
    messages: [
      { id: 'u1', role: 'user', content: 'первый вопрос' },
      { id: 'a1', role: 'assistant', content: 'первый ответ' },
      { id: 'u2', role: 'user', content: 'второй вопрос' },
      { id: 'a2', role: 'assistant', content: 'второй ответ' }
    ]
  };
  eq('запрос для первого ответа', api.findRegenerationRequest(chat, 'a1'), 'первый вопрос');
  eq('запрос для второго ответа', api.findRegenerationRequest(chat, 'a2'), 'второй вопрос');
  eq('неизвестное сообщение', api.findRegenerationRequest(chat, 'нет'), null);

  const noUser = { messages: [{ id: 'a1', role: 'assistant', content: 'ответ' }] };
  eq('нет запроса — нет перегенерации', api.findRegenerationRequest(noUser, 'a1'), null);
}

console.log('');
if (failures.length) {
  console.log(`${failures.length} check(s) failed: ${failures.join(', ')}`);
  process.exit(1);
}
console.log('All feedback and regeneration checks passed.');
