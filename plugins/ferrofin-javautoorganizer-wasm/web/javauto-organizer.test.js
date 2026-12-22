'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const vm = require('node:vm');

const html = fs.readFileSync(path.join(__dirname, 'javauto-organizer.html'), 'utf8');
const badgePreviewScript = fs.readFileSync(path.join(__dirname, 'badge-preview.js'), 'utf8');
const script = html.match(/<script type="text\/javascript">([\s\S]*?)<\/script>/)[1]
  .replace('var additionalSources = [];', 'var additionalSources = ' + fs.readFileSync(path.join(__dirname, '../assets/catalogs.json'), 'utf8') + ';')
  .replace('/* badge-preview */', badgePreviewScript);
const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]);
const checkboxIds = new Set([...html.matchAll(/<input[^>]*\bid="([^"]+)"[^>]*type="checkbox"[^>]*>/g)].map((match) => match[1]));
const passwordIds = new Set([...html.matchAll(/<input[^>]*\bid="([^"]+)"[^>]*type="password"[^>]*>/g)].map((match) => match[1]));
function copy(value) { return value === undefined ? undefined : JSON.parse(JSON.stringify(value)); }
function element(id) {
  const result = { id, type: checkboxIds.has(id) ? 'checkbox' : passwordIds.has(id) ? 'password' : 'text', checked: false, style: {}, textContent: '', listeners: {}, addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); }, dispatch(name) { for (const fn of this.listeners[name] || []) fn.call(this, { preventDefault() {} }); } };
  result.focus = () => { result.focused = true; };
  let value = '';
  Object.defineProperty(result, 'value', { get() { return value; }, set(next) { value = next == null ? '' : String(next); } });
  return result;
}
async function flush() { for (let i = 0; i < 16; i++) await new Promise((resolve) => setImmediate(resolve)); }
function harness(config = {}, http = { Origins: [], RestartRequired: true }) {
  const nodes = Object.fromEntries(ids.map((id) => [id, element(id)]));
  nodes.ExtraCatalogs.insertAdjacentHTML = (where, markup) => {
    assert.equal(where, 'beforeend');
    for (const [tag, id] of markup.matchAll(/<[^>]+\bid="([^"]+)"[^>]*>/g)) {
      assert.ok(!nodes[id], 'duplicate field ' + id);
      nodes[id] = element(id);
      nodes[id].type = tag.match(/type="([^"]+)"/)?.[1] || 'text';
    }
  };
  const page = element('page'); const form = element('form');
  const calls = []; const network = []; const updates = []; const errors = []; const results = [];
  let currentConfig = copy(config); let httpState = copy(http); let httpError; let configError; let updateError;
  page.querySelector = (selector) => selector === '.javautoOrganizerForm' ? form : nodes[selector.slice(1)];
  const context = { console, URL, Promise, document: { querySelector: () => page }, ApiClient: {
    getUrl(path) { return '/' + path; },
    ajax(options) {
      calls.push(copy(options));
      if (options.type === 'GET') return Promise.resolve(copy(httpState));
      assert.equal(options.type, 'POST');
      assert.equal(options.dataType, 'json');
      if (httpError) return Promise.reject(httpError);
      const body = JSON.parse(options.data);
      httpState = { Origins: body.Origins.map((origin) => ({
        Origin: origin.Origin,
        Credentials: origin.CredentialIds.map((Id) => ({ Id, Configured: true })),
        ProxyConfigured: Boolean(origin.ProxyUrl || (!origin.ClearProxy && httpState.Origins.find((old) => old.Origin === origin.Origin)?.ProxyConfigured))
      })), RestartRequired: true };
      return Promise.resolve(copy(httpState));
    },
    getPluginConfiguration() { network.push('config-get'); return configError ? Promise.reject(configError) : Promise.resolve(copy(currentConfig)); },
    updatePluginConfiguration(id, next) { if (updateError) return Promise.reject(updateError); updates.push(copy(next)); return Promise.resolve({ ok: true }); },
  }, Dashboard: { showLoadingMsg() {}, hideLoadingMsg() {}, alert(dialog) { if (dialog.callback) { errors.push(dialog); dialog.callback(); } else results.push(dialog); }, processPluginConfigurationUpdateResult(value) { results.push(value); } } };
  vm.createContext(context); vm.runInContext(script, context, { filename: 'javauto-organizer.html' });
  return { nodes, calls, network, updates, errors, results, setHttpState(value) { httpState = copy(value); }, failHttp(error) { httpError = error; }, failConfig(error) { configError = error; }, failUpdate(error) { updateError = error; },
    async show() { page.dispatch('pageshow'); await flush(); }, async save() { form.dispatch('submit'); await flush(); } };
}
const r18TokenId = html.match(/<label[^>]*for="([^"]+)">R18\.dev 密钥<\/label>/)[1];
const sourceTokenIds = ['SourceConfigs-javbus-Token', 'SourceConfigs-javdb-Token', r18TokenId];

test('badge preview keeps the same corner size across poster resolutions', () => {
  const preview = vm.createContext({ input: element, scalarKeys: [], badgeTypes: [] });
  vm.runInContext(badgePreviewScript, preview);
  for (const [width, height] of [[135, 200], [180, 270], [300, 450], [600, 400]]) {
    const draws = [];
    const canvas = { width, height, getContext: () => ({
      createLinearGradient: () => ({ addColorStop() {} }),
      fillRect() {},
      drawImage(...args) { draws.push(args); },
    }) };
    for (const overlay of [{ width: 68, height: 30 }, { width: 240, height: 42 }, { width: 90, height: 230 }]) {
      preview.paintBadgePreview(canvas, overlay, 'top-left', 0.85, 12);
      const [, left, top, badgeWidth, badgeHeight] = draws.at(-1);
      assert.equal(left, 12);
      assert.equal(top, 12);
      assert.ok(badgeWidth > 0 && badgeWidth * 100 <= width * 35 * 7 / 8);
      assert.ok(badgeHeight > 0 && badgeHeight * 100 <= height * 25 * 7 / 8);
    }
  }
});

test('all six badge styles render smaller on mobile and web posters', () => {
  const layout = JSON.parse(fs.readFileSync(path.join(__dirname, '../assets/badge-layout.json'), 'utf8'));
  const atlas = JSON.parse(fs.readFileSync(path.join(__dirname, '../assets/badge-fonts.json'), 'utf8'));
  const scriptWithAssets = badgePreviewScript
    .replace('/* badge-layout */ null', JSON.stringify(layout))
    .replace('/* badge-fonts */ null', JSON.stringify(atlas));
  const draws = [];
  function fakeCanvas() {
    return {
      width: 0,
      height: 0,
      getContext() {
        return {
          createImageData(width, height) { return { data: new Uint8ClampedArray(width * height * 4) }; },
          createLinearGradient() { return { addColorStop() {} }; },
          putImageData() {}, beginPath() {}, moveTo() {}, lineTo() {}, quadraticCurveTo() {}, closePath() {}, fill() {}, stroke() {}, clip() {}, save() {}, restore() {}, translate() {}, rotate() {}, fillRect() {},
          drawImage(...args) { draws.push(args); },
        };
      },
    };
  }
  const preview = vm.createContext({
    document: { createElement: () => fakeCanvas() },
    atob: (value) => Buffer.from(value, 'base64').toString('binary'),
    input: () => ({ addEventListener() {} }),
    scalarKeys: [],
    badgeTypes: [],
  });
  vm.runInContext(scriptWithAssets, preview);
  const styles = ['pill_row', 'glass', 'ribbon', 'capsule', 'gold', 'cute_glass'];
  for (const style of styles) {
    const overlay = preview.previewBadgeOverlay(
      [['subtitle', '中字'], ['cracked', 'LTX'], ['4k', '4K']], style, 'top-left', atlas.presets.rounded,
    );
    assert.ok(overlay.width > 0 && overlay.height > 0, style);
    for (const [width, height] of [[135, 200], [300, 450], [600, 400]]) {
      const canvas = { width, height, getContext: () => ({
        createLinearGradient: () => ({ addColorStop() {} }),
        fillRect() {},
        drawImage(...args) { draws.push(args); },
      }) };
      const drawCount = draws.length;
      preview.paintBadgePreview(canvas, overlay, 'top-left', 0.85, 12);
      const [, left, top, badgeWidth, badgeHeight] = draws[drawCount];
      assert.equal(left, 12, style);
      assert.equal(top, 12, style);
      assert.ok(badgeWidth * 100 <= width * 35 * 7 / 8, style + ' poster width ' + width);
      assert.ok(badgeHeight * 100 <= height * 25 * 7 / 8, style + ' poster height ' + height);
      if (width === 600) {
        const oldMaxWidth = Math.min(width * 35 / 100, width - 24, overlay.width * height / 216);
        const oldMaxHeight = Math.min(height * 25 / 100, height - 24, overlay.height * height / 216);
        const oldScale = Math.min(oldMaxWidth / overlay.width, oldMaxHeight / overlay.height);
        assert.ok(Math.max(badgeWidth / overlay.width, badgeHeight / overlay.height) < oldScale,
          style + ' did not shrink relative to the previous layout');
      }
    }
  }
});

test('badge options round trip and preserve legacy fixed text', async () => {
  const env = harness({ WatermarkText: '自定义', WatermarkThumb: false, WatermarkBadgeTypes: ['4k'] });
  await env.show();
  assert.equal(env.nodes.WatermarkMode.value, 'text');
  assert.equal(env.nodes.WatermarkThumb.checked, false);
  assert.equal(env.nodes['WatermarkBadge-4k'].checked, true);
  assert.equal(env.nodes['WatermarkBadge-8k'].checked, false);
  env.nodes.WatermarkMode.value = 'automatic';
  env.nodes.WatermarkStyle.value = 'ribbon';
  env.nodes.WatermarkFont.value = 'serif';
  env.nodes.WatermarkCrackModel.checked = false;
  await env.save();
  const saved = env.updates[0];
  assert.equal(saved.WatermarkMode, 'automatic');
  assert.equal(saved.WatermarkStyle, 'ribbon');
  assert.equal(saved.WatermarkFont, 'serif');
  assert.equal(saved.WatermarkThumb, false);
  assert.equal(saved.WatermarkCrackModel, false);
  assert.deepEqual(saved.WatermarkBadgeTypes, ['4k']);
  assert.equal(saved.WatermarkText, '自定义');
});

test('all service credentials are password inputs and use new-password without exposing refs', () => {
  const idsToCheck = ['OpenAIToken', 'MetaTubeToken', ...sourceTokenIds];
  for (const id of idsToCheck) {
    const match = html.match(new RegExp(`<input[^>]*id="${id}"[^>]*>`));
    assert.ok(match, id); assert.match(match[0], /type="password"/); assert.match(match[0], /autocomplete="new-password"/);
  }
  assert.doesNotMatch(html, /<select[^>]+CredentialId/);
  assert.match(html, /自定义 HTTPS|外部 HTTPS/);
});

test('tokens only go to HttpOrigins POST and IDs are inferred from URL', async () => {
  const env = harness(); await env.show();
  env.nodes.OpenAIToken.value = 'secret-openai'; env.nodes.MetaTubeToken.value = 'secret-meta';
  env.nodes['SourceConfigs-javbus-Token'].value = 'secret-bus'; env.nodes['SourceConfigs-javdb-Token'].value = 'secret-db'; env.nodes[r18TokenId].value = 'secret-r18';
  env.nodes['SourceConfigs-javbus-BaseUrl'].value = 'https://javbus.com/catalog';
  env.nodes['SourceConfigs-javdb-BaseUrl'].value = 'https://www.javdb.com';
  await env.save();
  assert.equal(env.calls.length, 3);
  const post = JSON.parse(env.calls.find((call) => call.type === 'POST').data);
  assert.deepEqual(post.Credentials.map(({ Id, Origin, Token }) => [Id, Origin, Token]), [
    ['openai', 'https://api.openai.com', 'secret-openai'], ['metatube', 'https://metatube', 'secret-meta'],
    ['javbus_alt', 'https://javbus.com', 'secret-bus'], ['javdb_www', 'https://www.javdb.com', 'secret-db'], ['r18dev', 'https://r18.dev', 'secret-r18'],
  ]);
  assert.equal(JSON.stringify(env.updates[0]).includes('secret-'), false);
  assert.equal(env.updates[0].OpenAICredentialId, 'openai');
  assert.equal(env.updates[0].SourceConfigs.javbus.CredentialId, 'javbus_alt');
  assert.equal(env.updates[0].SourceConfigs.javdb.CredentialId, 'javdb_www');
  assert.deepEqual(env.calls.map((call) => call.type), ['GET', 'GET', 'POST']);
});

test('all catalog sources are unique and the new private fields never enter public configuration', async () => {
  const env = harness();
  await env.show();
  const fields = [
    ['JavdbCookie', 'javdb_cookie', 'https://javdb.com', 'sid=private-db; lang=cn'],
    ['SourceConfigs-carib-Token', 'carib_cookie', 'https://www.caribbeancom.com', 'sid=private-carib'],
    ['SourceConfigs-javlibrary-Token', 'javlibrary_cookie', 'https://www.javlibrary.com', 'id=private-lib'],
    ['SourceConfigs-theporndb-Token', 'theporndb', 'https://api.theporndb.net', 'private-api'],
  ];
  for (const [field,,, value] of fields) {
    assert.equal(env.nodes[field].type, 'password');
    env.nodes[field].value = value;
  }
  env.nodes['SourceConfigs-avbase-Enabled'].checked = true;
  env.nodes['SourceConfigs-avbase-Proxy'].value = 'https://private-proxy.example:3128';
  await env.save();
  assert.equal(env.errors.length, 0);
  const update = JSON.parse(env.calls.at(-1).data);
  const saved = env.updates[0].SourceConfigs;
  assert.equal(Object.keys(saved).length, 22);
  assert.equal(saved.javlibrary.BaseUrl, 'https://www.javlibrary.com/cn');
  assert.equal(saved.avbase.Enabled, true);
  assert.equal(saved.javdb.CredentialId, 'javdb_cookie');
  assert.equal(saved.theporndb.CredentialId, 'theporndb');
  assert.doesNotMatch(JSON.stringify(env.updates), /private-/);
  for (const [field, id, origin, value] of fields) {
    assert.deepEqual(update.Credentials.find(entry => entry.Id === id), {
      Id: id, Origin: origin, Token: value.replace('; ', ';')
    });
    assert.equal(env.nodes[field].value, '');
  }
  env.nodes.JavdbCookieClear.checked = true;
  await env.save();
  const next = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(next.ClearCredentials, ['javdb_cookie']);
  assert.equal(env.updates[1].SourceConfigs.theporndb.CredentialId, 'theporndb');
  assert.ok(next.Credentials.every(entry => !Object.hasOwn(entry, 'Token')));
});

test('invalid cookie values are rejected before saving', async () => {
  for (const value of ['not-a-pair', 'sid=abc\r\nOther: injected', 'sid=abc; bad']) {
    const env = harness();
    await env.show();
    env.nodes.JavdbCookie.value = value;
    await env.save();
    assert.match(env.errors[0].message, /Cookie/);
    assert.ok(env.calls.every(call => call.type === 'GET'));
  }
});

test('source proxies are sent only to private storage and bound to the selected origin', async () => {
  const env = harness();
  await env.show();
  const proxy = 'http://' + 'operator' + ':test-only@proxy.example:8080';
  env.nodes['SourceConfigs-dmm-Enabled'].checked = true;
  env.nodes['SourceConfigs-dmm-Proxy'].value = proxy;
  await env.save();
  const post = JSON.parse(env.calls.find((call) => call.type === 'POST').data);
  assert.deepEqual(post.Origins, [{
    Origin: 'https://api.video.dmm.co.jp', CredentialIds: [], ProxyUrl: proxy
  }]);
  assert.equal(env.updates[0].SourceConfigs.dmm.Enabled, true);
  assert.ok(!JSON.stringify(env.updates[0]).includes(proxy));
  assert.equal(env.nodes['SourceConfigs-dmm-Proxy'].value, '');
  assert.equal(env.nodes['SourceConfigs-dmm-ProxyStatus'].textContent, '已配置代理');
});

test('main service hosts without configured keys write empty IDs and expose no reference control', async () => {
  const env = harness({ SourceConfigs: {
    javbus: { BaseUrl: 'https://www.javbus.com' },
    javdb: { BaseUrl: 'https://javdb.com' },
    r18dev: { BaseUrl: 'https://r18.dev' },
  } });
  await env.show(); await env.save();
  assert.equal(env.updates[0].SourceConfigs.javbus.CredentialId, '');
  assert.equal(env.updates[0].SourceConfigs.javdb.CredentialId, '');
  assert.equal(env.updates[0].SourceConfigs.r18dev.CredentialId, '');
  assert.doesNotMatch(html, /id="(?:OpenAI|MetaTube|SourceConfigs-[^\"]+)-CredentialId"/);
});

test('empty token keeps configured secret, explicit clear removes it, unknown grants remain', async () => {
  const grants = { Origins: [
    { Origin: 'https://api.openai.com', Credentials: [{ Id: 'openai', Configured: true }] },
    { Origin: 'https://private.example', Credentials: [{ Id: 'admin-private', Configured: true }] },
    { Origin: 'https://www.javbus.com', Credentials: [{ Id: 'javbus', Configured: true }] },
  ], RestartRequired: true };
  const env = harness({}, grants); await env.show(); await env.save();
  const post1 = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(post1.Credentials, [
    { Id: 'openai', Origin: 'https://api.openai.com' },
    { Id: 'admin-private', Origin: 'https://private.example' },
    { Id: 'javbus', Origin: 'https://www.javbus.com' },
  ]);
  assert.equal(env.updates[0].OpenAICredentialId, 'openai');
  assert.deepEqual(post1.ClearCredentials, []);
  assert.ok(post1.Origins.some((entry) => entry.Origin === 'https://private.example' && entry.CredentialIds.includes('admin-private')));
  env.nodes.OpenAIClear.checked = true; await env.save();
  const post2 = JSON.parse(env.calls.at(-1).data);
  assert.ok(post2.ClearCredentials.includes('openai'));
  assert.equal(post2.Origins.find((entry) => entry.Origin === 'https://api.openai.com').CredentialIds.includes('openai'), false);
  assert.equal(env.updates[1].OpenAICredentialId, '');
});

test('preferred MetaTube provider round trips independently of the provider filter', async () => {
  const env = harness({ metatube_preferred_provider: 'FastSource' }); await env.show();
  assert.equal(env.nodes.MetaTubePreferredProvider.value, 'FastSource');
  env.nodes.MetaTubePreferredProvider.value = 'first,second'; await env.save();
  assert.equal(env.updates.length, 0);
  assert.match(env.errors[0].message, /优先来源/);
  env.nodes.MetaTubePreferredProvider.value = ' Quick_1 '; await env.save();
  assert.equal(env.updates[0].MetaTubePreferredProvider, 'Quick_1');
  assert.equal(env.updates[0].MetaTubeProviderFilter, '');
  assert.equal(env.updates[0].metatube_preferred_provider, undefined);
});

test('same-origin token replacement does not request restart', async () => {
  const state = { Origins: [{ Origin: 'https://api.openai.com', Credentials: [{ Id: 'openai', Configured: true }] }], RestartRequired: true };
  const env = harness({}, state); await env.show();
  env.nodes.OpenAIToken.value = 'replacement-token'; env.nodes.WatermarkText.value = 'changed'; await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.ClearCredentials, []);
  assert.deepEqual(body.Credentials.find((entry) => entry.Id === 'openai'), { Id: 'openai', Origin: 'https://api.openai.com', Token: 'replacement-token' });
  assert.equal(env.updates[0].OpenAICredentialId, 'openai');
  assert.doesNotMatch(env.nodes.javautoValidationMessage.textContent, /需要重启/);
  assert.deepEqual(env.results, [{ ok: true }]);
});

test('multiple configured secrets and all unknown private IDs survive a normal settings save', async () => {
  const state = { Origins: [
    { Origin: 'https://api.openai.com', Credentials: [{ Id: 'openai', Configured: true }, { Id: 'legacy-openai', Configured: true }] },
    { Origin: 'https://private-one.test', Credentials: [{ Id: 'private-one', Configured: true }] },
    { Origin: 'https://private-two.test', Credentials: [{ Id: 'private-two', Configured: true }] },
  ], RestartRequired: true };
  const env = harness({ WatermarkText: 'old' }, state); await env.show();
  env.nodes.WatermarkText.value = 'ordinary setting updated'; await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.Credentials, [
    { Id: 'openai', Origin: 'https://api.openai.com' },
    { Id: 'legacy-openai', Origin: 'https://api.openai.com' },
    { Id: 'private-one', Origin: 'https://private-one.test' },
    { Id: 'private-two', Origin: 'https://private-two.test' },
  ]);
  assert.equal(env.updates[0].WatermarkText, 'ordinary setting updated');
  assert.equal(env.nodes.javautoValidationMessage.textContent.includes('需要重启'), false);
});

test('stale unconfigured IDs are removed and count as a grant change', async () => {
  const state = { Origins: [{ Origin: 'https://private.example', Credentials: [{ Id: 'stale-id', Configured: false }] }], RestartRequired: true };
  const env = harness({}, state); await env.show(); await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.Origins, [{ Origin: 'https://private.example', CredentialIds: [] }]);
  assert.deepEqual(body.Credentials, []);
  assert.match(env.nodes.javautoValidationMessage.textContent, /需要重启/);
});

test('token and clear together fail before any network request', async () => {
  const env = harness(); await env.show();
  env.nodes.OpenAIToken.value = 'secret-combo'; env.nodes.OpenAIClear.checked = true;
  env.calls.length = 0; env.network.length = 0;
  await env.save();
  assert.equal(env.network.length, 0); assert.equal(env.calls.length, 0); assert.equal(env.updates.length, 0);
  assert.match(env.errors[0].message, /不能同时填写新密钥并勾选清除/);
  assert.equal(env.errors[0].message.includes('secret-combo'), false);
});

test('clear is rejected when GET does not show a configured credential', async () => {
  const env = harness({}, { Origins: [{ Origin: 'https://api.openai.com', Credentials: [{ Id: 'openai', Configured: false }] }], RestartRequired: true });
  await env.show(); env.nodes.OpenAIClear.checked = true; await env.save();
  assert.equal(env.calls.filter((call) => call.type === 'POST').length, 0);
  assert.equal(env.updates.length, 0);
  assert.match(env.errors[0].message, /没有可清除的已保存密钥/);
});

test('OpenAI-compatible translation accepts a custom HTTPS origin and stores its key privately', async () => {
  const env = harness(); await env.show();
  env.nodes.OpenAIBaseUrl.value = 'https://translate.example.net:8443/openai/v1';
  env.nodes.OpenAIToken.value = 'private-translation-token';
  await env.save();
  const update = JSON.parse(env.calls.find((call) => call.type === 'POST').data);
  assert.deepEqual(update.Origins, [{ Origin: 'https://translate.example.net:8443', CredentialIds: ['openai-custom'] }]);
  assert.deepEqual(update.Credentials, [{ Id: 'openai-custom', Origin: 'https://translate.example.net:8443', Token: 'private-translation-token' }]);
  assert.equal(env.updates[0].OpenAICredentialId, 'openai-custom');
  assert.equal(env.updates[0].OpenAIBaseUrl, 'https://translate.example.net:8443/openai/v1');
  assert.match(env.nodes.javautoValidationMessage.textContent, /需要重启/);
});

test('OpenAI-compatible translation supports an anonymous custom endpoint grant', async () => {
  const env = harness(); await env.show();
  env.nodes.OpenAIBaseUrl.value = 'https://translate.example.net/v1';
  await env.save();
  const update = JSON.parse(env.calls.find((call) => call.type === 'POST').data);
  assert.deepEqual(update.Origins, [{ Origin: 'https://translate.example.net', CredentialIds: [] }]);
  assert.deepEqual(update.Credentials, []);
  assert.equal(env.updates[0].OpenAICredentialId, '');
});

test('custom MetaTube HTTPS origin receives anonymous grant and empty ID; HTTPS ports are accepted', async () => {
  const env = harness(); await env.show();
  env.nodes.MetaTubeBaseUrl.value = 'https://media.example.net:8443/api'; await env.save();
  const body = JSON.parse(env.calls.find((call) => call.type === 'POST').data);
  assert.ok(body.Origins.some((entry) => entry.Origin === 'https://media.example.net:8443' && entry.CredentialIds.length === 0));
  assert.equal(env.updates[0].MetaTubeCredentialId, '');
  for (const url of ['http://media.example.net', 'https://user@media.example.net', 'https://media.example.net/?key=x']) {
    const invalid = harness(); await invalid.show(); invalid.nodes.MetaTubeBaseUrl.value = url; await invalid.save();
    assert.equal(invalid.calls.some((call) => call.type === 'POST'), false, url);
  }
});

test('JavBus origin changes preserve the old grant and never bind its token to the new ID', async () => {
  const config = { SourceConfigs: { javbus: { BaseUrl: 'https://www.javbus.com', CredentialId: 'javbus' } } };
  const http = { Origins: [{ Origin: 'https://www.javbus.com', Credentials: [{ Id: 'javbus', Configured: true }] }], RestartRequired: true };
  const env = harness(config, http); await env.show(); env.nodes['SourceConfigs-javbus-BaseUrl'].value = 'https://javbus.com'; await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.ClearCredentials, []);
  assert.equal(body.Credentials.some((credential) => credential.Id === 'javbus_alt'), false);
  assert.equal(body.Origins.find((entry) => entry.Origin === 'https://www.javbus.com').CredentialIds.includes('javbus'), true);
  assert.equal(body.Origins.some((entry) => entry.Origin === 'https://javbus.com'), false);
  assert.equal(env.updates[0].SourceConfigs.javbus.CredentialId, '');
});

test('JavDB host rotation leaves old secret at old origin and selects anonymous at the new host', async () => {
  const state = { Origins: [{ Origin: 'https://javdb.com', Credentials: [{ Id: 'javdb', Configured: true }] }], RestartRequired: true };
  const env = harness({ SourceConfigs: { javdb: { BaseUrl: 'https://javdb.com', CredentialId: 'javdb' } } }, state);
  await env.show(); env.nodes['SourceConfigs-javdb-BaseUrl'].value = 'https://www.javdb.com'; await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.ClearCredentials, []);
  assert.ok(body.Credentials.some((entry) => entry.Id === 'javdb' && entry.Origin === 'https://javdb.com' && !Object.hasOwn(entry, 'Token')));
  assert.equal(body.Credentials.some((entry) => entry.Id === 'javdb_www'), false);
  assert.equal(env.updates[0].SourceConfigs.javdb.CredentialId, '');
});

test('MetaTube custom ID moves without a token by retaining the old secret and adding an anonymous grant', async () => {
  const oldOrigin = 'https://old-metadata.example:9443'; const newOrigin = 'https://new-metadata.example:8443';
  const state = { Origins: [{ Origin: oldOrigin, Credentials: [{ Id: 'metatube-custom', Configured: true }] }], RestartRequired: true };
  const env = harness({ MetaTubeBaseUrl: oldOrigin, MetaTubeCredentialId: 'metatube-custom' }, state);
  await env.show(); env.nodes.MetaTubeBaseUrl.value = newOrigin + '/api'; await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.ClearCredentials, []);
  assert.ok(body.Credentials.some((entry) => entry.Id === 'metatube-custom' && entry.Origin === oldOrigin && !Object.hasOwn(entry, 'Token')));
  assert.deepEqual(body.Origins.find((entry) => entry.Origin === newOrigin).CredentialIds, []);
  assert.equal(env.updates[0].MetaTubeCredentialId, '');
  assert.match(env.nodes.javautoValidationMessage.textContent, /需要重启/);
});

test('MetaTube custom ID rotates atomically with a new token and no ClearCredentials', async () => {
  const oldOrigin = 'https://old-metadata.example:9443'; const newOrigin = 'https://new-metadata.example:8443';
  const state = { Origins: [{ Origin: oldOrigin, Credentials: [{ Id: 'metatube-custom', Configured: true }] }], RestartRequired: true };
  const env = harness({ MetaTubeBaseUrl: oldOrigin, MetaTubeCredentialId: 'metatube-custom' }, state);
  await env.show(); env.nodes.MetaTubeBaseUrl.value = newOrigin; env.nodes.MetaTubeToken.value = 'rotation-secret'; await env.save();
  const body = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(body.ClearCredentials, []);
  assert.deepEqual(body.Credentials.find((entry) => entry.Id === 'metatube-custom'), { Id: 'metatube-custom', Origin: newOrigin, Token: 'rotation-secret' });
  assert.equal(body.Credentials.some((entry) => entry.Id === 'metatube-custom' && entry.Origin === oldOrigin), false);
  assert.equal(env.updates[0].MetaTubeCredentialId, 'metatube-custom');
});

test('MetaTube clear after switching from default origin clears the old configured ID and keeps custom anonymous grant', async () => {
  const state = { Origins: [
    { Origin: 'https://metatube', Credentials: [{ Id: 'metatube', Configured: true }] },
    { Origin: 'https://api.openai.com', Credentials: [{ Id: 'openai', Configured: true }] },
  ], RestartRequired: true };
  const env = harness({ MetaTubeBaseUrl: 'https://metatube', MetaTubeCredentialId: 'metatube' }, state);
  await env.show(); env.nodes.MetaTubeBaseUrl.value = 'https://external-meta.example:9443'; env.nodes.MetaTubeClear.checked = true; await env.save();
  const posts = env.calls.filter((call) => call.type === 'POST');
  assert.equal(posts.length, 1);
  const body = JSON.parse(posts[0].data);
  assert.deepEqual(body.ClearCredentials, ['metatube']);
  assert.equal(body.Credentials.some((entry) => entry.Id === 'metatube'), false);
  assert.deepEqual(body.Origins.find((entry) => entry.Origin === 'https://external-meta.example:9443').CredentialIds, []);
  assert.ok(body.Credentials.some((entry) => entry.Id === 'openai' && entry.Origin === 'https://api.openai.com'));
  assert.equal(env.updates[0].MetaTubeCredentialId, '');
});

test('JavBus clear after switching from www to apex clears only configured JavBus IDs', async () => {
  const state = { Origins: [
    { Origin: 'https://www.javbus.com', Credentials: [{ Id: 'javbus', Configured: true }] },
    { Origin: 'https://javdb.com', Credentials: [{ Id: 'javdb', Configured: true }] },
  ], RestartRequired: true };
  const env = harness({ SourceConfigs: { javbus: { BaseUrl: 'https://www.javbus.com', CredentialId: 'javbus' } }, OpenAICredentialId: '' }, state);
  await env.show(); env.nodes['SourceConfigs-javbus-BaseUrl'].value = 'https://javbus.com'; env.nodes['SourceConfigs-javbus-Clear'].checked = true; await env.save();
  const posts = env.calls.filter((call) => call.type === 'POST');
  assert.equal(posts.length, 1);
  const body = JSON.parse(posts[0].data);
  assert.deepEqual(body.ClearCredentials, ['javbus']);
  assert.equal(body.Credentials.some((entry) => entry.Id === 'javbus_alt'), false);
  assert.ok(body.Credentials.some((entry) => entry.Id === 'javdb' && entry.Origin === 'https://javdb.com'));
  assert.equal(env.updates[0].SourceConfigs.javbus.CredentialId, '');
});

test('security grant failure reports its stage and does not update plugin config', async () => {
  const env = harness(); await env.show(); env.nodes.OpenAIToken.value = 'secret'; env.failHttp(new Error('grant rejected')); await env.save();
  assert.equal(env.updates.length, 0); assert.equal(env.errors.length, 1);
  assert.match(env.errors[0].message, /保存安全源站授权失败/); assert.equal(env.errors[0].message.includes('secret'), false);
});

test('ordinary config failure reports separately and preserves unknown public settings', async () => {
  const env = harness({ Extra: { keep: true }, SourceConfigs: { future: { Custom: 7 } } }); await env.show();
  env.nodes.OpenAIToken.value = 'private-token'; await env.save();
  assert.deepEqual(env.updates[0].Extra, { keep: true }); assert.deepEqual(env.updates[0].SourceConfigs.future, { Custom: 7 });
  assert.equal(JSON.stringify(env.updates[0]).includes('private-token'), false);
  assert.match(env.nodes.javautoValidationMessage.textContent, /需要重启/);
});

test('ordinary update errors identify the public-config phase and redact entered tokens', async () => {
  const env = harness(); await env.show(); env.nodes.OpenAIToken.value = 'sensitive-value';
  env.failUpdate({ status: 400, statusText: 'backend echoed sensitive-value' });
  await env.save();
  assert.equal(env.errors.length, 1);
  assert.equal(env.errors[0].title, '设置仅部分保存');
  assert.equal(env.nodes.OpenAIConfigured.textContent, '已保存');
  assert.equal(env.nodes.OpenAIToken.value, '');
  assert.equal(env.results.length, 0);
  assert.match(env.errors[0].message, /HTTP 400/);
  assert.match(env.errors[0].message, /保存普通插件设置失败/);
  assert.match(env.errors[0].message, /安全源站授权已保存，但普通插件设置未保存/);
  assert.equal(env.errors[0].message.includes('sensitive-value'), false);
  assert.equal(env.nodes.javautoValidationMessage.textContent.includes('sensitive-value'), false);
});

test('configured status is generic and never reveals credential IDs or tokens', async () => {
  const env = harness({}, { Origins: [{ Origin: 'https://api.openai.com', Credentials: [{ Id: 'openai', Configured: true }] }], RestartRequired: true }); await env.show();
  assert.equal(env.nodes.OpenAIConfigured.textContent, '已保存');
  assert.equal(env.nodes.OpenAIConfigured.textContent.includes('openai'), false);
  assert.equal(env.nodes.OpenAIToken.value, '');
});

test('invalid input names the field, focuses it and keeps the form intact without writing', async () => {
  for (const [field, value, reason] of [
    ['MetaTubeBaseUrl', 'http://test.example', /MetaTube.*https:/],
    ['OpenAIBaseUrl', 'https://test.example/?key=never-display-this', /OpenAI.*查询参数/],
    ['SourceConfigs-javbus-BaseUrl', 'https://test.example', /javbus.*默认地址/],
    ['OpenAIToken', 'invalid token', /OpenAI.*空格/],
  ]) {
    const env = harness(); await env.show();
    env.nodes.MetaTubeToken.value = 'keep-private';
    env.nodes[field].value = value;
    await env.save();
    assert.equal(env.errors[0].title, '设置未保存');
    assert.match(env.errors[0].message, reason);
    assert.doesNotMatch(env.nodes.javautoValidationMessage.textContent, /undefined|never-display-this|keep-private/);
    assert.equal(env.nodes[field].focused, true);
    assert.equal(env.nodes.MetaTubeToken.value, 'keep-private');
    assert.equal(env.nodes.javautoSave.disabled, false);
    assert.ok(env.calls.every(call => call.type === 'GET'));
    assert.equal(env.updates.length, 0);
  }
});

test('a failed load or permission denial reports the HTTP status without exposing server text', async () => {
  const env = harness();
  env.failConfig({ status: 401 }); await env.show(); await env.save();
  assert.equal(env.nodes.javautoSave.disabled, true);
  assert.match(env.errors[0].message, /HTTP 401.*重新登录/);
  env.failConfig(null); await env.show();
  env.nodes.MetaTubeToken.value = 'hidden-token';
  env.failHttp({ status: 403, statusText: 'hidden-token' }); await env.save();
  assert.equal(env.errors[1].title, '设置未保存');
  assert.match(env.errors[1].message, /HTTP 403/);
  assert.match(env.errors[1].message, /安全网关/);
  assert.doesNotMatch(env.errors[1].message, /undefined|hidden-token/);
  assert.equal(env.nodes.MetaTubeToken.value, 'hidden-token');
  assert.equal(env.updates.length, 0);
});

test('confirmed key status changes immediately on save, origin change and clear', async () => {
  const env = harness(); await env.show();
  env.nodes.MetaTubeBaseUrl.value = 'https://first.example/api';
  env.nodes.MetaTubeToken.value = 'private-value';
  await Promise.all([env.save(), env.save()]);
  assert.equal(env.results.length, 1);
  assert.match(env.results[0].title, /已保存.*重启/);
  assert.match(env.results[0].message, /重启 Ferrofin 服务后再刮削/);
  assert.equal(env.nodes.MetaTubeToken.value, '');
  assert.equal(env.nodes.MetaTubeConfigured.textContent, '已保存');
  assert.match(env.nodes.javautoValidationMessage.textContent, /设置已保存.*需要重启/);
  env.nodes.MetaTubeBaseUrl.value = 'https://other.example';
  env.nodes.MetaTubeBaseUrl.dispatch('input');
  assert.equal(env.nodes.MetaTubeConfigured.textContent, '未保存密钥');
  env.nodes.MetaTubeBaseUrl.value = 'https://first.example/other';
  env.nodes.MetaTubeBaseUrl.dispatch('input');
  assert.equal(env.nodes.MetaTubeConfigured.textContent, '已保存');
  env.nodes.MetaTubeClear.checked = true; await env.save();
  assert.equal(env.nodes.MetaTubeConfigured.textContent, '未保存密钥');
  assert.equal(env.nodes.MetaTubeClear.checked, false);
});

test('a lost reply distinguishes unconfirmed writes from confirmed ones', async () => {
  const env = harness(); await env.show();
  env.nodes.MetaTubeToken.value = 'private-value';
  env.failHttp(new Error('offline')); await env.save();
  assert.match(env.errors[0].title, /未能确认密钥/);
  assert.equal(env.nodes.MetaTubeToken.value, 'private-value');
  env.failHttp(null); env.failUpdate(new Error('offline')); await env.save();
  assert.match(env.errors[1].title, /普通设置.*待确认/);
  assert.match(env.errors[1].message, /密钥授权已保存/);
  assert.equal(env.nodes.MetaTubeToken.value, '');
  assert.equal(env.nodes.MetaTubeConfigured.textContent, '已保存');
  assert.equal(env.results.length, 0);
});
