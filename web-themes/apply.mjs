#!/usr/bin/env node
/**
 * Applies Ferrofin's custom Web UI themes onto a cloned jellyfin-web tree
 * prior to `npm run build:production`.
 *
 * Usage: node web-themes/apply.mjs <jellyfin-web-dir>
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const webDir = process.argv[2];

if (!webDir) {
    console.error('Usage: node apply.mjs <jellyfin-web-dir>');
    process.exit(1);
}

const THEME_ID = 'cyanrose';
const THEME_ENTRY = {
    name: '青灰粉 · 浅白 (Cyan Rose)',
    id: THEME_ID,
    color: '#f6f8f9',
    default: true
};

function read(relPath) {
    return fs.readFileSync(path.join(webDir, relPath), 'utf8').replace(/\r\n/g, '\n');
}

function write(relPath, content) {
    fs.writeFileSync(path.join(webDir, relPath), content, 'utf8');
}

function replaceOrFail(content, search, replacement, label) {
    if (!content.includes(search)) {
        throw new Error(`Expected anchor not found in ${label}: ${JSON.stringify(search)}`);
    }
    return content.replace(search, replacement);
}

// 1. Copy theme source directory into src/themes/<id>
const srcThemeDir = path.join(__dirname, THEME_ID);
const dstThemeDir = path.join(webDir, 'src', 'themes', THEME_ID);
fs.cpSync(srcThemeDir, dstThemeDir, { recursive: true });
console.log(`[web-themes] copied ${THEME_ID} -> ${dstThemeDir}`);

// 2. Extend MUI ColorSchemeOverrides in src/themes/styles.d.ts
{
    const rel = 'src/themes/styles.d.ts';
    let content = read(rel);
    if (!content.includes(`${THEME_ID}: true;`)) {
        content = replaceOrFail(
            content,
            '        blueradiance: true;',
            `        blueradiance: true;\n        ${THEME_ID}: true;`,
            rel
        );
        write(rel, content);
    }
    console.log(`[web-themes] patched ${rel}`);
}

// 3. Register theme in src/themes/index.ts
{
    const rel = 'src/themes/index.ts';
    let content = read(rel);
    if (!content.includes(`import ${THEME_ID} from './${THEME_ID}';`)) {
        content = replaceOrFail(
            content,
            "import blueradiance from './blueradiance';",
            `import blueradiance from './blueradiance';\nimport ${THEME_ID} from './${THEME_ID}';`,
            rel
        );
    }
    if (!content.includes(`        ${THEME_ID},`)) {
        content = replaceOrFail(
            content,
            '        blueradiance,',
            `        blueradiance,\n        ${THEME_ID},`,
            rel
        );
    }
    write(rel, content);
    console.log(`[web-themes] patched ${rel}`);
}

// 4. Register theme as default in src/config.json (keeping dark & all built-in themes)
{
    const rel = 'src/config.json';
    const cfg = JSON.parse(read(rel));
    if (!Array.isArray(cfg.themes)) {
        throw new Error(`${rel} missing themes array`);
    }
    const existing = cfg.themes
        .filter((t) => t.id !== THEME_ID)
        .map((t) => {
            const copy = { ...t };
            delete copy.default;
            return copy;
        });
    cfg.themes = [THEME_ENTRY, ...existing];
    write(rel, `${JSON.stringify(cfg, null, 2)}\n`);
    console.log(`[web-themes] patched ${rel} (${cfg.themes.length} themes, default=${THEME_ID})`);
}

// 5. Update initial synchronous fallback theme in src/scripts/settings/webSettings.js
{
    const rel = 'src/scripts/settings/webSettings.js';
    let content = read(rel);
    const oldBlock = `const baseDefaultTheme = {\n    'name': 'Dark',\n    'id': 'dark',\n    'default': true\n};`;
    const newBlock = `const baseDefaultTheme = {\n    'name': '${THEME_ENTRY.name}',\n    'id': '${THEME_ID}',\n    'color': '${THEME_ENTRY.color}',\n    'default': true\n};`;
    if (!content.includes(`'id': '${THEME_ID}'`)) {
        content = replaceOrFail(content, oldBlock, newBlock, rel);
        write(rel, content);
    }
    console.log(`[web-themes] patched ${rel}`);
}

// 6. Set light porcelain pre-paint background & theme-color in src/index.html
{
    const rel = 'src/index.html';
    let content = read(rel);
    content = content.replace(
        '<meta id="themeColor" name="theme-color" content="#202020">',
        `<meta id="themeColor" name="theme-color" content="${THEME_ENTRY.color}">`
    );
    content = content.replace(
        'background-color: #101010;\n            color: rgba(255, 255, 255, 0.7);',
        'background-color: #f6f8f9;\n            color: #5b6875;'
    );
    write(rel, content);
    console.log(`[web-themes] patched ${rel}`);
}

// 7. Add UI theme switcher card into Dashboard -> Personalization (Branding)
{
    const srcCard = path.join(__dirname, 'components', 'ThemeSwitcherCard.tsx');
    const dstCard = path.join(webDir, 'src', 'apps', 'dashboard', 'features', 'branding', 'ThemeSwitcherCard.tsx');
    fs.mkdirSync(path.dirname(dstCard), { recursive: true });
    fs.copyFileSync(srcCard, dstCard);
    console.log(`[web-themes] copied ThemeSwitcherCard.tsx -> ${dstCard}`);

    const rel = 'src/apps/dashboard/routes/branding/index.tsx';
    let content = read(rel);
    const importLine = "import ThemeSwitcherCard from 'apps/dashboard/features/branding/ThemeSwitcherCard';";
    if (!content.includes(importLine)) {
        content = replaceOrFail(
            content,
            "import { getBrandingOptionsQuery, QUERY_KEY, useBrandingOptions } from 'apps/dashboard/features/branding/api/useBrandingOptions';",
            `import { getBrandingOptionsQuery, QUERY_KEY, useBrandingOptions } from 'apps/dashboard/features/branding/api/useBrandingOptions';\n${importLine}`,
            rel
        );
    }
    if (!content.includes('<ThemeSwitcherCard />')) {
        content = replaceOrFail(
            content,
            `                            <Typography variant='h1'>\n                                {globalize.translate('HeaderBranding')}\n                            </Typography>`,
            `                            <Typography variant='h1'>\n                                {globalize.translate('HeaderBranding')}\n                            </Typography>\n\n                            <ThemeSwitcherCard />`,
            rel
        );
    }
    write(rel, content);
    console.log(`[web-themes] patched ${rel}`);
}

// 8. Always render crisp percentage beside task progress bars (including library scan)
{
    const srcTaskProgress = path.join(__dirname, 'components', 'TaskProgress.tsx');
    const dstTaskProgress = path.join(
        webDir,
        'src',
        'apps',
        'dashboard',
        'features',
        'tasks',
        'components',
        'TaskProgress.tsx'
    );
    fs.copyFileSync(srcTaskProgress, dstTaskProgress);
    console.log(`[web-themes] copied TaskProgress.tsx -> ${dstTaskProgress}`);
}

// 9. Place "播放统计" as the first sub-item under Dashboard -> Playback
{
    const serverDrawerRel = 'src/apps/dashboard/components/drawer/sections/ServerDrawerSection.tsx';
    let serverDrawer = read(serverDrawerRel);
    const playbackStatsPath = '/configurationpage?name=FerrofinPlaybackStats';
    if (!serverDrawer.includes(playbackStatsPath)) {
        serverDrawer = replaceOrFail(
            serverDrawer,
            `const PLAYBACK_PATHS = [\n    '/dashboard/playback/transcoding',`,
            `const PLAYBACK_STATS_PATH = '${playbackStatsPath}';\n\nconst isPlaybackStatsRoute = (loc: { pathname: string; search: string }) =>\n    loc.pathname === '/configurationpage'\n    && new URLSearchParams(loc.search).get('name') === 'FerrofinPlaybackStats';\n\nconst PLAYBACK_PATHS = [\n    '/dashboard/playback/transcoding',`,
            serverDrawerRel
        );
        serverDrawer = replaceOrFail(
            serverDrawer,
            'const [ isPlaybackSectionOpen, setIsPlaybackSectionOpen ] = useState(PLAYBACK_PATHS.includes(location.pathname));',
            'const [ isPlaybackSectionOpen, setIsPlaybackSectionOpen ] = useState(PLAYBACK_PATHS.includes(location.pathname) || isPlaybackStatsRoute(location));',
            serverDrawerRel
        );
        serverDrawer = replaceOrFail(
            serverDrawer,
            `            <Collapse in={isPlaybackSectionOpen} timeout='auto' unmountOnExit>\n                <List component='div' disablePadding>\n                    <ListItemLink to='/dashboard/playback/transcoding' sx={{ pl: 4 }}>`,
            `            <Collapse in={isPlaybackSectionOpen} timeout='auto' unmountOnExit>\n                <List component='div' disablePadding>\n                    <ListItemLink to={PLAYBACK_STATS_PATH} sx={{ pl: 4 }}>\n                        <ListItemText inset primary='播放统计' />\n                    </ListItemLink>\n                    <ListItemLink to='/dashboard/playback/transcoding' sx={{ pl: 4 }}>`,
            serverDrawerRel
        );
        write(serverDrawerRel, serverDrawer);
    }
    console.log(`[web-themes] patched ${serverDrawerRel}`);

    const pluginDrawerRel = 'src/apps/dashboard/components/drawer/sections/PluginDrawerSection.tsx';
    let pluginDrawer = read(pluginDrawerRel);
    if (!pluginDrawer.includes(playbackStatsPath)) {
        pluginDrawer = replaceOrFail(
            pluginDrawer,
            '                excludePaths={pagesInfo?.map(p => `/${Dashboard.getPluginUrl(p.Name)}`)}',
            `                excludePaths={[\n                    '${playbackStatsPath}',\n                    ...(pagesInfo?.map(p => \`/\${Dashboard.getPluginUrl(p.Name)}\`) ?? [])\n                ]}`,
            pluginDrawerRel
        );
        pluginDrawer = replaceOrFail(
            pluginDrawer,
            '            {pagesInfo?.map(pageInfo => (',
            `            {pagesInfo?.filter(pageInfo => pageInfo.Name !== 'FerrofinPlaybackStats').map(pageInfo => (`,
            pluginDrawerRel
        );
        write(pluginDrawerRel, pluginDrawer);
    }
    console.log(`[web-themes] patched ${pluginDrawerRel}`);
}

// 10. Add "网页端登录控制" switch card into Dashboard -> General (Settings)
{
    const srcCard = path.join(__dirname, 'components', 'WebAccessCard.tsx');
    const dstCard = path.join(webDir, 'src', 'apps', 'dashboard', 'features', 'settings', 'WebAccessCard.tsx');
    fs.mkdirSync(path.dirname(dstCard), { recursive: true });
    fs.copyFileSync(srcCard, dstCard);
    console.log(`[web-themes] copied WebAccessCard.tsx -> ${dstCard}`);

    const rel = 'src/apps/dashboard/routes/settings/index.tsx';
    let content = read(rel);
    const importLine = "import WebAccessCard from 'apps/dashboard/features/settings/WebAccessCard';";
    if (!content.includes(importLine)) {
        content = replaceOrFail(
            content,
            "import { useLocalizationOptions } from 'apps/dashboard/features/settings/api/useLocalizationOptions';",
            `import { useLocalizationOptions } from 'apps/dashboard/features/settings/api/useLocalizationOptions';\n${importLine}`,
            rel
        );
    }
    if (!content.includes('<WebAccessCard />')) {
        content = replaceOrFail(
            content,
            `                            <Typography variant='h1'>{globalize.translate('Settings')}</Typography>`,
            `                            <Typography variant='h1'>{globalize.translate('Settings')}</Typography>\n\n                            <WebAccessCard />`,
            rel
        );
    }
    write(rel, content);
    console.log(`[web-themes] patched ${rel}`);
}
