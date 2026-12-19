'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, 'javauto-organizer.html'), 'utf8');
const script = html.match(/<script type="text\/javascript">([\s\S]*?)<\/script>/)[1];
const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]);
const checkboxIds = new Set([...html.matchAll(/<input[^>]*\bid="([^"]+)"[^>]*type="checkbox"[^>]*>/g)].map((match) => match[1]));

function copy(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function makeElement(id) {
  const element = {
    id,
    type: checkboxIds.has(id) ? 'checkbox' : 'text',
    checked: false,
    style: {},
    textContent: '',
    listeners: {},
    addEventListener(name, callback) {
      (this.listeners[name] ||= []).push(callback);
    },
    dispatch(name) {
      for (const callback of this.listeners[name] || []) {
        callback.call(this, { preventDefault() {} });
      }
    },
  };
  let value = '';
  Object.defineProperty(element, 'value', {
    get() { return value; },
    set(next) { value = next == null ? '' : String(next); },
  });
  return element;
}

async function flush() {
  for (let index = 0; index < 12; index += 1) {
    await new Promise((resolve) => setImmediate(resolve));
  }
}

function harness() {
  const elements = Object.fromEntries(ids.map((id) => [id, makeElement(id)]));
  const page = makeElement('page');
  const form = makeElement('form');
  const reads = [];
  const updates = [];
  const errors = [];
  const results = [];
  let rejectUpdate = null;
  page.querySelector = (selector) => selector === '.javautoOrganizerForm' ? form : elements[selector.slice(1)];
  const context = {
    console,
    URL,
    document: { querySelector: (selector) => selector === '#javautoOrganizerConfig' ? page : null },
    ApiClient: {
      getPluginConfiguration(pluginId) {
        assert.equal(pluginId, '01cc53ec-c415-4108-bbd4-a684a9801a32');
        assert.ok(reads.length, 'a configuration read must be scheduled by the test');
        return Promise.resolve(copy(reads.shift()));
      },
      updatePluginConfiguration(pluginId, config) {
        assert.equal(pluginId, '01cc53ec-c415-4108-bbd4-a684a9801a32');
        if (rejectUpdate) return Promise.reject(rejectUpdate);
        updates.push(copy(config));
        return Promise.resolve({ ok: true });
      },
    },
    Dashboard: {
      showLoadingMsg() {},
      hideLoadingMsg() {},
      processErrorResponse(error) { errors.push(error); },
      processPluginConfigurationUpdateResult(result) { results.push(result); },
    },
  };
  vm.createContext(context);
  vm.runInContext(script, context, { filename: 'javauto-organizer.html' });
  return {
    elements,
    errors,
    updates,
    results,
    async show(config) {
      reads.push(config);
      page.dispatch('pageshow');
      await flush();
    },
    async save(latest) {
      reads.push(latest);
      form.dispatch('submit');
      await flush();
    },
    failSave(error) { rejectUpdate = error; },
  };
}

const scalarDefaults = {
  Enabled: true,
  TranslateEnabled: true,
  OpenAICredentialId: 'openai',
  OpenAIBaseUrl: '',
  OpenAIModel: 'gpt-4o-mini',
  GoogleTranslateFallback: true,
  GoogleTranslateBaseUrl: 'https://translate.googleapis.com/translate_a/single',
  MetaTubeEnabled: false,
  MetaTubeBaseUrl: 'https://metatube',
  MetaTubeCredentialId: 'metatube',
  MetaTubeProviderFilter: '',
  WatermarkEnabled: true,
  WatermarkText: '无码',
  WatermarkPosition: 'top-left',
  WatermarkOpacity: 0.85,
  WatermarkMarginPixels: 12,
};

const sourceDefaults = {
  javbus: { Enabled: true, CredentialId: '', BaseUrl: 'https://www.javbus.com', Retries: 1 },
  javdb: { Enabled: true, CredentialId: '', BaseUrl: 'https://javdb.com', Retries: 1 },
  r18dev: { Enabled: true, CredentialId: '', BaseUrl: 'https://r18.dev', Retries: 1 },
};

const sourceCredentialOptions = {
  javbus: ['', 'javbus', 'javbus_alt'],
  javdb: ['', 'javdb', 'javdb_www'],
  r18dev: ['', 'r18dev'],
};

const topAliases = [
  'enabled', 'translate_enabled', 'openai_credential_id', 'openai_base_url',
  'openai_model', 'google_translate_fallback', 'google_translate_base_url',
  'metatube_enabled', 'metatube_base_url', 'metatube_credential_id',
  'metatube_provider_filter', 'watermark_enabled', 'watermark_text',
  'watermark_position', 'watermark_opacity', 'watermark_margin_pixels', 'source_configs',
];

function assertCanonicalSources(saved) {
  assert.ok(saved.SourceConfigs);
  assert.equal(Object.hasOwn(saved, 'source_configs'), false);
  for (const name of Object.keys(sourceDefaults)) {
    const source = saved.SourceConfigs[name];
    assert.ok(source, `missing ${name}`);
    for (const alias of ['enabled', 'credential_id', 'base_url', 'retries']) {
      assert.equal(Object.hasOwn(source, alias), false, `${name}.${alias} was not removed`);
    }
  }
}

function sourceOptionValues(name) {
  const id = `SourceConfigs-${name}-CredentialId`;
  const select = html.match(new RegExp(`<select[^>]*id="${id}"[^>]*>([\\s\\S]*?)</select>`))[1];
  return [...select.matchAll(/<option value="([^"]*)"/g)].map((match) => match[1]);
}

test('{} renders and saves the complete Rust/runtime defaults', async () => {
  const env = harness();
  await env.show({});
  for (const [key, expected] of Object.entries(scalarDefaults)) {
    const node = env.elements[key];
    if (node.type === 'checkbox') assert.equal(node.checked, expected, key);
    else assert.equal(node.value, String(expected), key);
  }
  for (const [name, fields] of Object.entries(sourceDefaults)) {
    for (const [field, expected] of Object.entries(fields)) {
      const node = env.elements[`SourceConfigs-${name}-${field}`];
      if (field === 'Enabled') assert.equal(node.checked, expected);
      else assert.equal(node.value, String(expected), `${name}.${field}`);
    }
  }
  await env.save({});
  assert.deepEqual(env.updates, [{ ...scalarDefaults, SourceConfigs: copy(sourceDefaults) }]);
});

test('sparse config fills defaults while preserving explicit zero and false', async () => {
  const sparse = {
    Enabled: false,
    WatermarkOpacity: 0,
    WatermarkMarginPixels: 0,
    SourceConfigs: { javdb: { Enabled: false, Retries: 0, Future: 'keep' } },
  };
  const env = harness();
  await env.show(sparse);
  assert.equal(env.elements.Enabled.checked, false);
  assert.equal(env.elements.WatermarkOpacity.value, '0');
  assert.equal(env.elements.WatermarkMarginPixels.value, '0');
  assert.equal(env.elements['SourceConfigs-javdb-Enabled'].checked, false);
  assert.equal(env.elements['SourceConfigs-javdb-Retries'].value, '0');
  await env.save(sparse);
  const saved = env.updates[0];
  assert.equal(saved.Enabled, false);
  assert.equal(saved.WatermarkOpacity, 0);
  assert.equal(saved.WatermarkMarginPixels, 0);
  assert.equal(saved.SourceConfigs.javdb.Enabled, false);
  assert.equal(saved.SourceConfigs.javdb.Retries, 0);
  assert.equal(saved.SourceConfigs.javdb.Future, 'keep');
  assert.equal(saved.TranslateEnabled, true);
  assert.equal(saved.SourceConfigs.javbus.Retries, 1);
});

test('snake_case-only config is read and rewritten once in PascalCase', async () => {
  const snake = {
    enabled: false,
    translate_enabled: false,
    openai_credential_id: '',
    openai_base_url: 'https://api.openai.com/v1',
    openai_model: 'snake-model',
    google_translate_fallback: false,
    google_translate_base_url: '',
    metatube_enabled: true,
    metatube_base_url: '',
    metatube_credential_id: '',
    metatube_provider_filter: 'javdb,javbus',
    watermark_enabled: false,
    watermark_text: '蛇形',
    watermark_position: 'center',
    watermark_opacity: 0,
    watermark_margin_pixels: 0,
    source_configs: {
      javbus: {
        enabled: false,
        credential_id: 'javbus',
        base_url: 'https://javbus.com/allowed/path',
        retries: 0,
        NestedUnknown: { keep: [1, 2] },
      },
      futureSource: { enabled: false, retries: 0, Anything: { preserved: true } },
    },
    FutureTop: { preserved: true },
  };
  const env = harness();
  await env.show(snake);
  assert.equal(env.elements.Enabled.checked, false);
  assert.equal(env.elements.OpenAIModel.value, 'snake-model');
  assert.equal(env.elements.WatermarkOpacity.value, '0');
  assert.equal(env.elements['SourceConfigs-javbus-Retries'].value, '0');
  await env.save(snake);
  const saved = env.updates[0];
  for (const alias of topAliases) assert.equal(Object.hasOwn(saved, alias), false, alias);
  assertCanonicalSources(saved);
  assert.equal(saved.Enabled, false);
  assert.equal(saved.TranslateEnabled, false);
  assert.equal(saved.OpenAICredentialId, '');
  assert.equal(saved.OpenAIBaseUrl, 'https://api.openai.com/v1');
  assert.equal(saved.OpenAIModel, 'snake-model');
  assert.equal(saved.GoogleTranslateFallback, false);
  assert.equal(saved.MetaTubeEnabled, true);
  assert.equal(saved.MetaTubeBaseUrl, '');
  assert.equal(saved.WatermarkEnabled, false);
  assert.equal(saved.WatermarkText, '蛇形');
  assert.equal(saved.WatermarkPosition, 'center');
  assert.equal(saved.WatermarkOpacity, 0);
  assert.equal(saved.WatermarkMarginPixels, 0);
  assert.equal(saved.SourceConfigs.javbus.Enabled, false);
  assert.equal(saved.SourceConfigs.javbus.CredentialId, 'javbus');
  assert.equal(saved.SourceConfigs.javbus.BaseUrl, 'https://javbus.com/allowed/path');
  assert.equal(saved.SourceConfigs.javbus.Retries, 0);
  assert.deepEqual(saved.SourceConfigs.javbus.NestedUnknown, { keep: [1, 2] });
  assert.deepEqual(saved.SourceConfigs.futureSource, { Enabled: false, Retries: 0, Anything: { preserved: true } });
  assert.deepEqual(saved.FutureTop, { preserved: true });
});

test('dual SourceConfigs preserve unknown entries/fields and PascalCase wins known conflicts', async () => {
  const dual = {
    Enabled: false,
    enabled: true,
    WatermarkOpacity: 0,
    watermark_opacity: 0.7,
    GoogleTranslateFallback: false,
    google_translate_fallback: true,
    PascalUnknown: { p: true },
    snake_unknown: { s: true },
    SourceConfigs: {
      javbus: {
        Enabled: false,
        Retries: 0,
        CredentialId: 'javbus',
        BaseUrl: 'https://www.javbus.com/custom',
        PascalField: { kept: true },
        NestedShared: { PascalChild: true },
        SharedUnknown: 'pascal',
      },
      PascalOnlySource: { FromPascal: true },
    },
    source_configs: {
      javbus: {
        enabled: true,
        retries: 3,
        credential_id: '',
        base_url: 'https://javbus.com',
        SnakeField: { kept: true },
        NestedShared: { SnakeChild: true },
        SharedUnknown: 'snake',
      },
      javdb: { enabled: false, retries: 0, SnakeOnly: 'kept' },
      SnakeOnlySource: { enabled: false, FromSnake: true },
    },
  };
  const env = harness();
  await env.show(dual);
  assert.equal(env.elements.Enabled.checked, false);
  assert.equal(env.elements.WatermarkOpacity.value, '0');
  assert.equal(env.elements.GoogleTranslateFallback.checked, false);
  assert.equal(env.elements['SourceConfigs-javbus-Retries'].value, '0');
  assert.equal(env.elements['SourceConfigs-javdb-Retries'].value, '0');
  await env.save(dual);
  const saved = env.updates[0];
  assert.equal(saved.Enabled, false);
  assert.equal(saved.WatermarkOpacity, 0);
  assert.equal(saved.GoogleTranslateFallback, false);
  assert.deepEqual(saved.PascalUnknown, { p: true });
  assert.deepEqual(saved.snake_unknown, { s: true });
  assertCanonicalSources(saved);
  assert.equal(saved.SourceConfigs.javbus.Enabled, false);
  assert.equal(saved.SourceConfigs.javbus.Retries, 0);
  assert.equal(saved.SourceConfigs.javbus.CredentialId, 'javbus');
  assert.equal(saved.SourceConfigs.javbus.BaseUrl, 'https://www.javbus.com/custom');
  assert.deepEqual(saved.SourceConfigs.javbus.PascalField, { kept: true });
  assert.deepEqual(saved.SourceConfigs.javbus.SnakeField, { kept: true });
  assert.deepEqual(saved.SourceConfigs.javbus.NestedShared, { PascalChild: true, SnakeChild: true });
  assert.equal(saved.SourceConfigs.javbus.SharedUnknown, 'pascal');
  assert.equal(saved.SourceConfigs.javdb.Enabled, false);
  assert.equal(saved.SourceConfigs.javdb.Retries, 0);
  assert.equal(saved.SourceConfigs.javdb.SnakeOnly, 'kept');
  assert.deepEqual(saved.SourceConfigs.PascalOnlySource, { FromPascal: true });
  assert.deepEqual(saved.SourceConfigs.SnakeOnlySource, { Enabled: false, FromSnake: true });
});

test('saving uses the latest pre-save configuration to retain new unknown fields', async () => {
  const env = harness();
  await env.show({ Initial: 'old' });
  const latest = {
    Initial: 'new',
    AddedByAnotherProcess: { token: 'not-a-secret', nested: [1, false] },
    SourceConfigs: { FutureSource: { Added: true } },
  };
  await env.save(latest);
  const saved = env.updates[0];
  assert.equal(saved.Initial, 'new');
  assert.deepEqual(saved.AddedByAnotherProcess, { token: 'not-a-secret', nested: [1, false] });
  assert.deepEqual(saved.SourceConfigs.FutureSource, { Added: true });
});

test('clearing optional numeric inputs restores real defaults instead of zero', async () => {
  const zeros = {
    WatermarkOpacity: 0,
    WatermarkMarginPixels: 0,
    SourceConfigs: { javbus: { Retries: 0 } },
  };
  const env = harness();
  await env.show(zeros);
  env.elements.WatermarkOpacity.value = '';
  env.elements.WatermarkMarginPixels.value = '';
  env.elements['SourceConfigs-javbus-Retries'].value = '';
  await env.save(zeros);
  const saved = env.updates[0];
  assert.equal(saved.WatermarkOpacity, 0.85);
  assert.equal(saved.WatermarkMarginPixels, 12);
  assert.equal(saved.SourceConfigs.javbus.Retries, 1);
});

test('numeric boundaries 0 and 256 save; 257 is rejected with feedback', async () => {
  const valid = harness();
  await valid.show({});
  valid.elements.WatermarkOpacity.value = '0';
  valid.elements.WatermarkMarginPixels.value = '256';
  valid.elements['SourceConfigs-javbus-Retries'].value = '0';
  valid.elements['SourceConfigs-javdb-Retries'].value = '3';
  await valid.save({});
  assert.equal(valid.updates[0].WatermarkOpacity, 0);
  assert.equal(valid.updates[0].WatermarkMarginPixels, 256);
  assert.equal(valid.updates[0].SourceConfigs.javbus.Retries, 0);
  assert.equal(valid.updates[0].SourceConfigs.javdb.Retries, 3);

  const invalid = harness();
  await invalid.show({});
  invalid.elements.WatermarkMarginPixels.value = '257';
  await invalid.save({});
  assert.equal(invalid.updates.length, 0);
  assert.equal(invalid.errors.length, 1);
  assert.match(invalid.errors[0].message, /0 到 256/);
  assert.match(invalid.elements.javautoValidationMessage.textContent, /0 到 256/);
});

test('opacity and source retry bounds reject values outside runtime rules', async () => {
  for (const [id, value, pattern] of [
    ['WatermarkOpacity', '1.01', /0 到 1/],
    ['SourceConfigs-r18dev-Retries', '4', /0 到 3/],
    ['SourceConfigs-javdb-Retries', '1.5', /整数/],
  ]) {
    const env = harness();
    await env.show({});
    env.elements[id].value = value;
    await env.save({});
    assert.equal(env.updates.length, 0, id);
    assert.match(env.errors[0].message, pattern, id);
  }
});

test('empty MetaTube address and valid source paths remain supported; invalid origins fail', async () => {
  const env = harness();
  const config = {
    MetaTubeBaseUrl: '',
    SourceConfigs: { javdb: { BaseUrl: 'https://www.javdb.com/effective/path/' } },
  };
  await env.show(config);
  assert.equal(env.elements.MetaTubeBaseUrl.value, '');
  await env.save(config);
  assert.equal(env.updates[0].MetaTubeBaseUrl, '');
  assert.equal(env.updates[0].SourceConfigs.javdb.BaseUrl, 'https://www.javdb.com/effective/path');

  for (const value of ['http://javdb.com', 'https://example.com', 'https://javdb.com:8443', 'https://javdb.com/path?q=1']) {
    const invalid = harness();
    await invalid.show({ SourceConfigs: { javdb: { BaseUrl: value } } });
    await invalid.save({ SourceConfigs: { javdb: { BaseUrl: value } } });
    assert.equal(invalid.updates.length, 0, value);
    assert.equal(invalid.errors.length, 1, value);
  }
});

test('fixed-address variants and same-host Google paths accepted by runtime stay valid', async () => {
  const config = {
    OpenAIBaseUrl: 'https://api.openai.com/v1///',
    MetaTubeBaseUrl: 'https://metatube/',
    GoogleTranslateBaseUrl: 'https://translate.googleapis.com/custom/path?existing=1',
  };
  const env = harness();
  await env.show(config);
  await env.save(config);
  assert.equal(env.updates[0].OpenAIBaseUrl, 'https://api.openai.com/v1');
  assert.equal(env.updates[0].MetaTubeBaseUrl, 'https://metatube');
  assert.equal(env.updates[0].GoogleTranslateBaseUrl, 'https://translate.googleapis.com/custom/path?existing=1');
});

test('own __proto__ keys survive copy, dual-map merge and save', async () => {
  const config = JSON.parse(`{
    "__proto__":{"top":{"__proto__":{"value":1}}},
    "SourceConfigs":{
      "__proto__":{"PascalOnly":{"__proto__":{"p":true}}},
      "shared":{"Nested":{"__proto__":{"p":true}}}
    },
    "source_configs":{
      "__proto__":{"SnakeOnly":{"__proto__":{"s":true}}},
      "shared":{"Nested":{"__proto__":{"s":true}}}
    }
  }`);
  const env = harness();
  await env.show(config);
  await env.save(config);
  const saved = env.updates[0];
  assert.equal(Object.hasOwn(saved, '__proto__'), true);
  assert.equal(Object.hasOwn(saved.__proto__.top, '__proto__'), true);
  assert.equal(saved.__proto__.top.__proto__.value, 1);
  assert.equal(Object.hasOwn(saved, 'source_configs'), false);
  const protoSource = saved.SourceConfigs.__proto__;
  assert.equal(Object.hasOwn(saved.SourceConfigs, '__proto__'), true);
  assert.equal(Object.hasOwn(protoSource.PascalOnly, '__proto__'), true);
  assert.equal(protoSource.PascalOnly.__proto__.p, true);
  assert.equal(Object.hasOwn(protoSource.SnakeOnly, '__proto__'), true);
  assert.equal(protoSource.SnakeOnly.__proto__.s, true);
  assert.equal(Object.hasOwn(saved.SourceConfigs.shared.Nested, '__proto__'), true);
  assert.deepEqual(saved.SourceConfigs.shared.Nested.__proto__, { p: true, s: true });
});

test('case-insensitive OpenAI credential variants stay enabled and save lowercase', async () => {
  for (const credential of ['OpenAI', 'OPENAI', 'oPeNaI']) {
    const config = { OpenAICredentialId: credential };
    const env = harness();
    await env.show(config);
    assert.equal(env.elements.OpenAICredentialId.value, 'openai', credential);
    await env.save(config);
    assert.equal(env.updates[0].OpenAICredentialId, 'openai', credential);
  }
  const sparseAlias = { OpenAICredentialId: null, openai_credential_id: 'OPENAI' };
  const env = harness();
  await env.show(sparseAlias);
  assert.equal(env.elements.OpenAICredentialId.value, 'openai');
  await env.save(sparseAlias);
  assert.equal(env.updates[0].OpenAICredentialId, 'openai');
  assert.equal(Object.hasOwn(env.updates[0], 'openai_credential_id'), false);
});

test('main and alternate source options are unique and save their origin-bound ids', async () => {
  const globallySeen = new Set();
  for (const [name, expected] of Object.entries(sourceCredentialOptions)) {
    const values = sourceOptionValues(name);
    assert.deepEqual(values, expected, name);
    assert.equal(new Set(values).size, values.length, `${name} has duplicate options`);
    for (const value of values.filter(Boolean)) {
      assert.equal(globallySeen.has(value), false, `${value} is offered for multiple origins`);
      globallySeen.add(value);
    }
  }

  for (const [name, baseUrl, credentialId] of [
    ['javbus', 'https://www.javbus.com/main', 'javbus'],
    ['javbus', 'https://javbus.com/alternate', 'javbus_alt'],
    ['javdb', 'https://javdb.com/main', 'javdb'],
    ['javdb', 'https://www.javdb.com/alternate', 'javdb_www'],
    ['r18dev', 'https://r18.dev', 'r18dev'],
  ]) {
    const config = { SourceConfigs: { [name]: { BaseUrl: baseUrl, CredentialId: credentialId } } };
    const env = harness();
    await env.show(config);
    assert.equal(env.elements[`SourceConfigs-${name}-CredentialId`].value, credentialId);
    assert.equal(env.elements.javautoValidationMessage.textContent, '');
    await env.save(config);
    assert.equal(env.updates[0].SourceConfigs[name].BaseUrl, baseUrl);
    assert.equal(env.updates[0].SourceConfigs[name].CredentialId, credentialId);
    assert.equal(env.elements.javautoValidationMessage.textContent, '');
  }
});

test('legacy javbus plus apex origin is preserved and diagnoses anonymous fallback', async () => {
  const config = {
    SourceConfigs: {
      javbus: { BaseUrl: 'https://javbus.com/legacy', CredentialId: 'javbus' },
    },
  };
  const env = harness();
  await env.show(config);
  const warning = env.elements.javautoValidationMessage.textContent;
  assert.match(warning, /javbus_alt/);
  assert.match(warning, /匿名抓取/);
  assert.match(warning, /private credential/);
  assert.equal(env.errors.length, 0);

  await env.save(config);
  assert.equal(env.updates.length, 1);
  assert.equal(env.updates[0].SourceConfigs.javbus.CredentialId, 'javbus');
  assert.equal(env.updates[0].SourceConfigs.javbus.BaseUrl, 'https://javbus.com/legacy');
  assert.equal(env.elements.javautoValidationMessage.textContent, warning);
  assert.equal(env.errors.length, 0);
});

test('an ApiClient update failure is surfaced and never reported as success', async () => {
  const env = harness();
  await env.show({});
  env.failSave(new Error('保存接口失败'));
  await env.save({});
  assert.equal(env.updates.length, 0);
  assert.equal(env.results.length, 0);
  assert.equal(env.errors.length, 1);
  assert.equal(env.errors[0].message, '保存接口失败');
  assert.equal(env.elements.javautoValidationMessage.textContent, '保存接口失败');
});

test('guest defaults and schema expose the same fixed values and nested source constraints', () => {
  const guest = fs.readFileSync(path.join(__dirname, '..', 'src', 'guest.rs'), 'utf8');
  const defaultJson = guest.match(/fn default_config\(\) -> String \{\s*r#"([\s\S]*?)"#\.into\(\)/)[1];
  const schemaJson = guest.match(/json_schema: r#"([\s\S]*?)"#\.into\(\)/)[1];
  const defaults = JSON.parse(defaultJson);
  const schema = JSON.parse(schemaJson);
  assert.equal(defaults.MetaTubeBaseUrl, 'https://metatube');
  assert.equal(defaults.WatermarkOpacity, 0.85);
  assert.equal(defaults.WatermarkMarginPixels, 12);
  assert.equal(schema.properties.MetaTubeBaseUrl.type, 'string');
  assert.equal(schema.properties.GoogleTranslateBaseUrl.type, 'string');
  assert.deepEqual(schema.properties.OpenAICredentialId.enum, ['', 'openai']);
  assert.equal(schema.properties.OpenAIBaseUrl.type, 'string');
  assert.deepEqual(schema.properties.MetaTubeCredentialId.enum, ['', 'metatube']);
  assert.equal(schema.properties.WatermarkMarginPixels.maximum, 256);
  assert.equal(schema.properties.WatermarkOpacity.maximum, 1);
  for (const name of Object.keys(sourceDefaults)) {
    const source = schema.properties.SourceConfigs.properties[name];
    assert.ok(source, name);
    assert.deepEqual(source.properties.CredentialId.enum, [...sourceCredentialOptions[name], null]);
    for (const field of ['Enabled', 'CredentialId', 'BaseUrl', 'Retries']) {
      assert.ok(source.properties[field], `${name}.${field}`);
    }
    assert.equal(source.properties.Retries.maximum, 3);
    assert.equal(source.additionalProperties, true);
  }
  assert.equal(schema.additionalProperties, true);
  assert.equal(schema.properties.SourceConfigs.additionalProperties, true);
});
