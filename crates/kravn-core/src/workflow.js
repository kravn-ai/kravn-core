// Lo que puede usar el guion de un workflow. Todo pasa por estas pocas funciones de Kravn.
(() => {
  const { __agent, __say, __sleep, __fatal, __max } = globalThis;
  for (const k of ['__agent', '__say', '__sleep', '__fatal', '__max']) delete globalThis[k];
  const ITEMS = 4096;
  const waiting = new Map(), timers = new Map();
  let agents = 0, tick = 0, current = null;
  const text = v => typeof v === 'string' ? v : v instanceof Error ? v.message : (JSON.stringify(v) ?? String(v));
  // Un error del guion que `parallel` no puede tapar.
  const fatal = why => { __fatal(why); throw new Error(why); };
  const list = (v, who) => {
    if (!Array.isArray(v)) fatal(`${who} necesita una lista, como ${who === 'parallel()' ? "parallel(files.map(f => () => agent('…' + f)))" : "pipeline(files, f => agent('…' + f))"}`);
    if (v.length > ITEMS) fatal(`${who} acepta hasta ${ITEMS} elementos y recibió ${v.length}`);
    return v;
  };
  // Un modelo chico suele olvidarse de `await`: lo que devuelve el guion se espera igual, también adentro.
  const settled = async v => {
    v = await v;
    if (Array.isArray(v)) return Promise.all(v.map(settled));
    if (v && typeof v === 'object' && Object.getPrototypeOf(v) === Object.prototype) {
      return Object.fromEntries(await Promise.all(Object.entries(v).map(async ([k, x]) => [k, await settled(x)])));
    }
    return v;
  };
  const forgot = e => e instanceof TypeError ? '\n¿Falta un `await`? agent(), parallel() y pipeline() devuelven promesas.' : '';
  const lost = (who, e) => { __say('log', `${who}: ${text(e?.message ?? e)}`); return null; };

  const api = {
    agent(prompt, opts) {
      opts = opts ?? {};
      if (typeof prompt !== 'string' || !prompt.trim()) fatal('agent() necesita el pedido, como texto');
      if (opts.isolation) fatal('`isolation` todavía no está en los workflows de Kravn. Dale a cada agente archivos distintos y sacá esa opción');
      if (opts.schema != null && typeof opts.schema !== 'object') fatal('`schema` tiene que ser un JSON Schema');
      if (agents >= __max) { __say('over', ''); return Promise.reject(new Error(`Workflow agent() call cap reached (${__max})`)); }
      const id = ++agents;
      return new Promise((yes, no) => {
        waiting.set(id, [yes, no]);
        __agent(id, prompt, JSON.stringify({ ...opts, phase: opts.phase ?? current }));
      });
    },
    async parallel(tasks, ...more) {
      if (typeof tasks === 'function') tasks = [tasks, ...more];
      return Promise.all(list(await tasks, 'parallel()').map(async (t, i) => {
        try { return (await (typeof t === 'function' ? t() : t)) ?? null; } catch (e) { return lost(`parallel ${i + 1}`, e); }
      }));
    },
    async pipeline(items, ...stages) {
      if (stages.some(s => typeof s !== 'function')) fatal('Cada etapa de pipeline() tiene que ser una función');
      return Promise.all(list(await items, 'pipeline()').map(async (item, i) => {
        let v = item;
        try { for (const s of stages) v = await s(v, item, i); } catch (e) { return lost(`pipeline ${i + 1}`, e); }
        return v ?? null;
      }));
    },
    phase(title) { current = String(title); __say('phase', current); },
    log(...all) { __say('log', all.map(text).join(' ')); },
    workflow() { fatal('Un workflow de Kravn todavía no puede llamar a otro'); },
    setTimeout(f, ms, ...args) { timers.set(++tick, () => f(...args)); __sleep(tick, Math.max(0, Number(ms) || 0)); return tick; },
    clearTimeout(id) { timers.delete(id); },
    budget: Object.freeze({ total: null, spent: () => 0, remaining: () => Infinity }),
  };
  Object.assign(globalThis, api, { console: { log: api.log, info: api.log, warn: api.log, error: api.log } });

  return {
    settle(id, ok, value) {
      const [yes, no] = waiting.get(id);
      waiting.delete(id);
      ok ? yes(JSON.parse(value)) : no(new Error(value));
    },
    wake(id) { const f = timers.get(id); timers.delete(id); f?.(); },
    start(main, args, done) {
      if (args !== undefined) globalThis.args = JSON.parse(args); else globalThis.args = undefined;
      main().then(settled).then(v => done(true, JSON.stringify(v ?? null) ?? 'null'), e => done(false, e instanceof Error ? `${e.name}: ${e.message}${forgot(e)}\n${e.stack ?? ''}` : text(e)));
    },
  };
})()
