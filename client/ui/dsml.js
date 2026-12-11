/*
 * Единый парсер DSML-разметки DeepSeek.
 *
 * DeepSeek отдаёт вызовы инструментов не только в fenced-блоке ```json:tool,
 * но и в своей нативной разметке DSML. Она крайне нестабильна по написанию:
 *
 *   <｜｜DSML｜｜ calls>      полноширинные разделители (U+FF5C)
 *   <|DSML||calls>            ASCII-разделители
 *   < | | DSML | | calls>     разделители с пробелами
 *   <｜DSML｜calls>            по одному разделителю
 *
 * Название контейнера тоже гуляет: calls / function_calls / tool_calls.
 * Внутри лежит либо обычный инструмент с тегами <parameter>, либо
 * `invoke name="json:tool"`, где тело — готовый JSON-объект вызова.
 *
 * Модуль ничего не знает про UI: он только разбирает текст и отдаёт
 * структурированные вызовы. Оба потребителя (Tauri-клиент и расширение
 * браузера) пользуются одним и тем же разбором.
 */
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  if (root) root.DeepUpgradeDsml = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // Голова тега: `</` + один или несколько разделителей + `DSML` + разделители.
  // Разделитель — ASCII `|` или полноширинный `｜`, между ними допустимы пробелы.
  const DSML_HEAD_RE = /<\s*(\/?)\s*(?:[|｜]\s*)+DSML\s*(?:[|｜]\s*)+/gi;

  // Канонические формы после нормализации.
  const INVOKE_RE = /<\|DSML\|\|invoke\b([^>]*)>([\s\S]*?)<\/\|DSML\|\|invoke\s*>/gi;
  const PARAM_RE = /<\|DSML\|\|parameter\b([^>]*)>([\s\S]*?)<\/\|DSML\|\|parameter\s*>/gi;
  const ATTR_RE = /([A-Za-z_][\w-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))/g;

  // Открывающий/закрывающий контейнер вызовов (любой из вариантов имени).
  const CALLS_OPEN_RE = /<\|DSML\|\|(?:function_|tool_)?calls\b[^>]*>/i;
  const CALLS_CLOSE_RE = /<\/\|DSML\|\|(?:function_|tool_)?calls\s*>/i;

  // Любой тег DSML — для подсчёта незакрытых блоков.
  const ANY_TAG_RE = /<(\/?)\|DSML\|\|([A-Za-z_][\w-]*)/g;

  function stripInvisibleChars(text) {
    return String(text == null ? '' : text)
      .replace(/[\u200B-\u200F\u2060\uFEFF\u00AD\u180E\u202A-\u202E]/g, '');
  }

  /**
   * Приводит любой вариант написания DSML-тегов к каноническому виду
   * `<|DSML||name ...>` / `</|DSML||name>`.
   */
  function normalize(text) {
    return stripInvisibleChars(text).replace(DSML_HEAD_RE, function (full, slash) {
      return '<' + (slash || '') + '|DSML||';
    });
  }

  /** Читает атрибуты вида name="value" / name='value' / name=value. */
  function parseAttributes(source) {
    const attrs = {};
    const text = String(source || '');
    ATTR_RE.lastIndex = 0;
    let match;
    while ((match = ATTR_RE.exec(text)) !== null) {
      const value = match[2] !== undefined
        ? match[2]
        : match[3] !== undefined ? match[3] : match[4];
      attrs[match[1].toLowerCase()] = value;
    }
    return attrs;
  }

  function normalizeAllowed(allowedTools) {
    if (allowedTools instanceof Set) return allowedTools;
    if (Array.isArray(allowedTools)) return new Set(allowedTools);
    if (allowedTools && typeof allowedTools === 'object') return new Set(Object.keys(allowedTools));
    return new Set();
  }

  function toolNameOf(raw) {
    return String(raw == null ? '' : raw).trim().toLowerCase();
  }

  /**
   * Значение параметра: `string="true"` — сырой текст, иначе пробуем JSON,
   * а если JSON невалиден — оставляем как есть (модель могла прислать строку).
   */
  function argumentValue(raw, isString) {
    const text = String(raw == null ? '' : raw);
    if (isString) {
      // Убираем только перевод строки, которым отформатирован блок.
      return text.replace(/^\r?\n/, '').replace(/\r?\n$/, '');
    }
    const trimmed = text.trim();
    if (!trimmed) return '';
    try {
      return JSON.parse(trimmed);
    } catch {
      return text;
    }
  }

  /** Разбирает тело <parameter> в объект аргументов. */
  function parseParameters(body) {
    const params = {};
    const text = String(body || '');
    PARAM_RE.lastIndex = 0;
    let match;
    while ((match = PARAM_RE.exec(text)) !== null) {
      const attrs = parseAttributes(match[1]);
      const name = String(attrs.name || '').trim();
      if (!name) continue;
      const isString = String(attrs.string || '').toLowerCase() === 'true';
      params[name] = argumentValue(match[2], isString);
    }
    return params;
  }

  /** Убирает из тела вызова посторонние теги параметров (в т.ч. «висячий» закрывающий). */
  function stripParameterTags(body) {
    return String(body || '')
      .replace(/<\|DSML\|\|parameter\b[^>]*>/gi, '')
      .replace(/<\/\|DSML\|\|parameter\s*>/gi, '')
      .trim();
  }

  /**
   * Приводит JSON-объект вызова к виду { tool, args }.
   * Поддерживает как плоский вид {"tool":"read","path":"..."},
   * так и вложенный {"tool":"read","args":{...}}.
   */
  function callFromJsonObject(parsed) {
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null;
    const tool = toolNameOf(parsed.tool);
    if (!tool) return null;
    const nested = parsed.args && typeof parsed.args === 'object' && !Array.isArray(parsed.args)
      ? parsed.args
      : {};
    const args = {};
    for (const key of Object.keys(parsed)) {
      if (key === 'tool' || key === 'args') continue;
      args[key] = parsed[key];
    }
    Object.assign(args, nested);
    return { tool: tool, args: args };
  }

  /**
   * Разбирает один <invoke>. Возвращает { tool, args } либо null,
   * если вызов не удалось распознать.
   */
  function parseInvoke(attrs, body) {
    const invokeName = String(attrs.name || '').trim();

    // `invoke name="json:tool"` — тело вызова это готовый JSON.
    if (invokeName.toLowerCase() === 'json:tool') {
      const jsonBody = stripParameterTags(body);
      let parsed = null;
      try {
        parsed = JSON.parse(jsonBody);
      } catch {
        parsed = null;
      }
      const fromJson = callFromJsonObject(parsed);
      if (fromJson) return fromJson;

      // JSON может лежать в параметре: <parameter name="arguments">{"tool":...}
      const params = parseParameters(body);
      for (const key of Object.keys(params)) {
        const candidate = callFromJsonObject(params[key]);
        if (candidate) return candidate;
      }
      return null;
    }

    if (!invokeName) return null;

    const params = parseParameters(body);

    // Иногда тело вызова — это сам JSON-объект аргументов.
    if (!Object.keys(params).length) {
      const rawBody = stripParameterTags(body);
      if (rawBody.startsWith('{')) {
        try {
          const parsed = JSON.parse(rawBody);
          if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
            Object.assign(params, parsed);
          }
        } catch {
          /* невалидный JSON — вызов не распознан */
        }
      }
    }

    return { tool: toolNameOf(invokeName), args: params };
  }

  /**
   * Есть ли незакрытые DSML-блоки (потоковый режим: разметка ещё не дописана).
   */
  function hasUnclosedMarkup(source) {
    const text = String(source || '');
    const stack = [];
    ANY_TAG_RE.lastIndex = 0;
    let match;
    while ((match = ANY_TAG_RE.exec(text)) !== null) {
      const isClose = match[1] === '/';
      const name = match[2].toLowerCase();
      if (isClose) {
        // Закрывающий тег снимает последний открытый такого же имени.
        for (let i = stack.length - 1; i >= 0; i -= 1) {
          if (stack[i] === name) {
            stack.splice(i, 1);
            break;
          }
        }
      } else {
        stack.push(name);
      }
    }
    return stack.length > 0;
  }

  /**
   * Разбирает текст на вызовы инструментов.
   *
   * Возвращает:
   *   calls        — массив { tool, args } (может быть несколько в одном блоке);
   *   hasMarkup    — в тексте была DSML-разметка;
   *   complete     — вся разметка закрыта (в потоковом режиме блок ещё дописывается);
   *   unknownTools — имена вызовов, которых нет в списке разрешённых.
   */
  function parseToolCalls(raw, allowedTools) {
    const result = { calls: [], hasMarkup: false, complete: true, unknownTools: [] };
    if (typeof raw !== 'string' || !raw.trim()) return result;

    const source = normalize(raw);
    if (!/<\|DSML\|\|/.test(source)) return result;

    result.hasMarkup = true;
    result.complete = !hasUnclosedMarkup(source);

    const allowed = normalizeAllowed(allowedTools);
    const useAllowList = allowed.size > 0;

    INVOKE_RE.lastIndex = 0;
    let match;
    while ((match = INVOKE_RE.exec(source)) !== null) {
      const attrs = parseAttributes(match[1]);
      const call = parseInvoke(attrs, match[2]);
      if (!call || !call.tool) continue;
      if (useAllowList && !allowed.has(call.tool)) {
        if (!result.unknownTools.includes(call.tool)) result.unknownTools.push(call.tool);
        continue;
      }
      result.calls.push(call);
    }

    return result;
  }

  /** Первый вызов инструмента (обратная совместимость с прежним API). */
  function parseToolCall(raw, allowedTools) {
    const parsed = parseToolCalls(raw, allowedTools);
    return parsed.calls.length ? parsed.calls[0] : null;
  }

  /** Хвост вида `<|DSML` / `< | | DSML` — ещё не дописанный тег. */
  function isPartialTagPrefix(text) {
    const tail = /<[^>]*$/.exec(String(text || ''));
    if (!tail) return false;
    const rest = tail[0].slice(1).replace(/[\s|｜/]/g, '').toLowerCase();
    return rest.length <= 4 && 'dsml'.startsWith(rest);
  }

  /**
   * Убирает DSML-разметку из текста, который показывают пользователю.
   *
   * isStreaming=true — текст ещё дописывается: незакрытый блок и «хвост» тега
   * вырезаются целиком, чтобы сырая разметка не мигала в чате.
   */
  function stripMarkup(raw, isStreaming) {
    let source = normalize(raw);

    // Полные блоки вызовов.
    source = source.replace(
      /<\|DSML\|\|(?:function_|tool_)?calls\b[^>]*>[\s\S]*?<\/\|DSML\|\|(?:function_|tool_)?calls\s*>/gi,
      ''
    );
    // Отдельные вызовы без контейнера.
    source = source.replace(
      /<\|DSML\|\|invoke\b[^>]*>[\s\S]*?<\/\|DSML\|\|invoke\s*>/gi,
      ''
    );

    if (isStreaming) {
      // Незакрытый блок вызовов — отрезаем до конца (разметка ещё дописывается).
      const openBlock = CALLS_OPEN_RE.exec(source);
      if (openBlock) source = source.slice(0, openBlock.index);
      const openInvoke = /<\|DSML\|\|invoke\b/i.exec(source);
      if (openInvoke) source = source.slice(0, openInvoke.index);
    }

    // Оставшиеся одиночные теги (например «висячий» </parameter>).
    source = source.replace(/<\/?\|DSML\|\|[^>]*>/gi, '');

    if (isStreaming) {
      // Не дописанный тег в хвосте.
      const tail = /<[^>]*$/.exec(source);
      if (tail && isPartialTagPrefix(tail[0])) source = source.slice(0, tail.index);
    }

    return source.trim();
  }

  return {
    normalize: normalize,
    parseAttributes: parseAttributes,
    parseToolCalls: parseToolCalls,
    parseToolCall: parseToolCall,
    stripMarkup: stripMarkup,
    hasUnclosedMarkup: hasUnclosedMarkup
  };
});
