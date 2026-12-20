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
const passwordIds = new Set([...html.matchAll(/<input[^>]*\bid="([^"]+)"[^>]*type="password"[^>]*>/g)].map((match) => match[1]));
function copy(value) { return value === undefined ? undefined : JSON.parse(JSON.stringify(value)); }
function element(id) {
  const result = { id, type: checkboxIds.has(id) ? 'checkbox' : passwordIds.has(id) ? 'password' : 'text', checked: false, style: {}, textContent: '', listeners: {}, addEventListener(name, fn) { (this.listeners[name] ||= []).push(fn); }, dispatch(name) { for (const fn of this.listeners[name] || []) fn.call(this, { preventDefault() {} }); } };
  let value = '';
  Object.defineProperty(result, 'value', { get() { return value; }, set(next) { value = next == null ? '' : String(next); } });
  return result;
}
async function flush() { for (let i = 0; i < 16; i++) await new Promise((resolve) => setImmediate(resolve)); }
function harness(config = {}, http = { Origins: [], RestartRequired: true }) {
  const nodes = Object.fromEntries(ids.map((id) => [id, element(id)]));
  const page = element('page'); const form = element('form');
  const calls = []; const network = []; const updates = []; const errors = []; const results = [];
  let currentConfig = copy(config); let httpState = copy(http); let httpError; let configError; let updateError;
  page.querySelector = (selector) => selector === '.javautoOrganizerForm' ? form : nodes[selector.slice(1)];
  const context = { console, URL, Promise, document: { querySelector: () => page }, ApiClient: {
    getUrl(path) { return '/' + path; },
    ajax(options) { calls.push(copy(options)); if (httpError && options.type === 'PUT') return Promise.reject(httpError); if (options.type === 'GET') return Promise.resolve(copy(httpState)); const body = JSON.parse(options.data); httpState = { Origins: body.Origins.map((origin) => ({ Origin: origin.Origin, Credentials: origin.CredentialIds.map((Id) => ({ Id, Configured: true })) })), RestartRequired: true }; return Promise.resolve({ RestartRequired: true }); },
    getPluginConfiguration() { network.push('config-get'); return configError ? Promise.reject(configError) : Promise.resolve(copy(currentConfig)); },
    updatePluginConfiguration(id, next) { if (updateError) return Promise.reject(updateError); updates.push(copy(next)); return Promise.resolve({ ok: true }); },
  }, Dashboard: { showLoadingMsg() {}, hideLoadingMsg() {}, processErrorResponse(error) { errors.push(error); }, processPluginConfigurationUpdateResult(value) { results.push(value); } } };
  vm.createContext(context); vm.runInContext(script, context, { filename: 'javauto-organizer.html' });
  return { nodes, calls, network, updates, errors, results, setHttpState(value) { httpState = copy(value); }, failHttp(error) { httpError = error; }, failConfig(error) { configError = error; }, failUpdate(error) { updateError = error; },
    async show() { page.dispatch('pageshow'); await flush(); }, async save() { form.dispatch('submit'); await flush(); } };
}
const r18TokenId = html.match(/<label[^>]*for="([^"]+)">R18\.dev 密钥<\/label>/)[1];
const sourceTokenIds = ['SourceConfigs-javbus-Token', 'SourceConfigs-javdb-Token', r18TokenId];

test('all service credentials are password inputs and use new-password without exposing refs', () => {
  const idsToCheck = ['OpenAIToken', 'MetaTubeToken', ...sourceTokenIds];
  for (const id of idsToCheck) {
    const match = html.match(new RegExp(`<input[^>]*id="${id}"[^>]*>`));
    assert.ok(match, id); assert.match(match[0], /type="password"/); assert.match(match[0], /autocomplete="new-password"/);
  }
  assert.doesNotMatch(html, /<select[^>]+CredentialId/);
  assert.match(html, /自定义 HTTPS|外部 HTTPS/);
});

test('tokens only go to HttpOrigins PUT and IDs are inferred from URL', async () => {
  const env = harness(); await env.show();
  env.nodes.OpenAIToken.value = 'secret-openai'; env.nodes.MetaTubeToken.value = 'secret-meta';
  env.nodes['SourceConfigs-javbus-Token'].value = 'secret-bus'; env.nodes['SourceConfigs-javdb-Token'].value = 'secret-db'; env.nodes[r18TokenId].value = 'secret-r18';
  env.nodes['SourceConfigs-javbus-BaseUrl'].value = 'https://javbus.com/catalog';
  env.nodes['SourceConfigs-javdb-BaseUrl'].value = 'https://www.javdb.com';
  await env.save();
  assert.equal(env.calls.length, 3);
  const put = JSON.parse(env.calls.find((call) => call.type === 'PUT').data);
  assert.deepEqual(put.Credentials.map(({ Id, Origin, Token }) => [Id, Origin, Token]), [
    ['openai', 'https://api.openai.com', 'secret-openai'], ['metatube', 'https://metatube', 'secret-meta'],
    ['javbus_alt', 'https://javbus.com', 'secret-bus'], ['javdb_www', 'https://www.javdb.com', 'secret-db'], ['r18dev', 'https://r18.dev', 'secret-r18'],
  ]);
  assert.equal(JSON.stringify(env.updates[0]).includes('secret-'), false);
  assert.equal(env.updates[0].OpenAICredentialId, 'openai');
  assert.equal(env.updates[0].SourceConfigs.javbus.CredentialId, 'javbus_alt');
  assert.equal(env.updates[0].SourceConfigs.javdb.CredentialId, 'javdb_www');
  assert.deepEqual(env.calls.map((call) => call.type), ['GET', 'GET', 'PUT']);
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
  const put1 = JSON.parse(env.calls.at(-1).data);
  assert.deepEqual(put1.Credentials, [
    { Id: 'openai', Origin: 'https://api.openai.com' },
    { Id: 'admin-private', Origin: 'https://private.example' },
    { Id: 'javbus', Origin: 'https://www.javbus.com' },
  ]);
  assert.equal(env.updates[0].OpenAICredentialId, 'openai');
  assert.deepEqual(put1.ClearCredentials, []);
  assert.ok(put1.Origins.some((entry) => entry.Origin === 'https://private.example' && entry.CredentialIds.includes('admin-private')));
  env.nodes.OpenAIClear.checked = true; await env.save();
  const put2 = JSON.parse(env.calls.at(-1).data);
  assert.ok(put2.ClearCredentials.includes('openai'));
  assert.equal(put2.Origins.find((entry) => entry.Origin === 'https://api.openai.com').CredentialIds.includes('openai'), false);
  assert.equal(env.updates[1].OpenAICredentialId, '');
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
  assert.equal(env.calls.filter((call) => call.type === 'PUT').length, 0);
  assert.equal(env.updates.length, 0);
  assert.match(env.errors[0].message, /没有可清除的已保存密钥/);
});

test('custom MetaTube HTTPS origin receives anonymous grant and empty ID; HTTPS ports are accepted', async () => {
  const env = harness(); await env.show();
  env.nodes.MetaTubeBaseUrl.value = 'https://media.example.net:8443/api'; await env.save();
  const body = JSON.parse(env.calls.find((call) => call.type === 'PUT').data);
  assert.ok(body.Origins.some((entry) => entry.Origin === 'https://media.example.net:8443' && entry.CredentialIds.length === 0));
  assert.equal(env.updates[0].MetaTubeCredentialId, '');
  for (const url of ['http://media.example.net', 'https://user@media.example.net', 'https://media.example.net/?key=x']) {
    const invalid = harness(); await invalid.show(); invalid.nodes.MetaTubeBaseUrl.value = url; await invalid.save();
    assert.equal(invalid.calls.some((call) => call.type === 'PUT'), false, url);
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
  const puts = env.calls.filter((call) => call.type === 'PUT');
  assert.equal(puts.length, 1);
  const body = JSON.parse(puts[0].data);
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
  const puts = env.calls.filter((call) => call.type === 'PUT');
  assert.equal(puts.length, 1);
  const body = JSON.parse(puts[0].data);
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
  env.failUpdate(new Error('backend echoed sensitive-value'));
  await env.save();
  assert.equal(env.errors.length, 1);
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
