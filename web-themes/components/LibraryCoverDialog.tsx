import Alert from '@mui/material/Alert';
import Box from '@mui/material/Box';
import Button from '@mui/material/Button';
import Chip from '@mui/material/Chip';
import CircularProgress from '@mui/material/CircularProgress';
import Dialog from '@mui/material/Dialog';
import DialogActions from '@mui/material/DialogActions';
import DialogContent from '@mui/material/DialogContent';
import DialogTitle from '@mui/material/DialogTitle';
import Divider from '@mui/material/Divider';
import FormControl from '@mui/material/FormControl';
import FormControlLabel from '@mui/material/FormControlLabel';
import InputLabel from '@mui/material/InputLabel';
import MenuItem from '@mui/material/MenuItem';
import Paper from '@mui/material/Paper';
import Select from '@mui/material/Select';
import Slider from '@mui/material/Slider';
import Stack from '@mui/material/Stack';
import Switch from '@mui/material/Switch';
import TextField from '@mui/material/TextField';
import Typography from '@mui/material/Typography';
import AutoAwesomeIcon from '@mui/icons-material/AutoAwesome';
import CheckCircleIcon from '@mui/icons-material/CheckCircle';
import RefreshIcon from '@mui/icons-material/Refresh';
import ShuffleIcon from '@mui/icons-material/Shuffle';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import { ServerConnections } from 'lib/jellyfin-apiclient';

export interface LibraryCoverTarget {
    id: string;
    name: string;
}

export interface LibraryCoverDialogProps {
    open: boolean;
    libraries: LibraryCoverTarget[];
    initialLibraryId?: string;
    onClose: () => void;
    onApplied?: (libraryId: string) => void;
}

interface CoverStyleDto {
    Index: number;
    Name: string;
    Description: string;
    Motion: string;
    Slots: number;
    Poster: boolean;
}

interface CoverFontDto {
    Key: string;
    Label: string;
    Cjk: boolean;
}

interface CoverCatalogDto {
    Styles: CoverStyleDto[];
    Fonts: CoverFontDto[];
}

interface CoverGenerateRequestDto {
    StyleIndex: number;
    Animated: boolean;
    AnimationFormat: string;
    AnimationDuration: number;
    AnimationFps: number;
    TitleZh?: string;
    TitleEn?: string;
    MainFont: string;
    SubFont: string;
    AccentColor?: string;
    BlurSize: number;
    ColorRatio: number;
    Seed?: number;
    ExcludeItemIds?: string[];
    PinItemIds?: string[];
}

interface CoverGenerateResultDto {
    MimeType: string;
    DataBase64: string;
    SizeBytes: number;
    SourceCount: number;
    StyleIndex: number;
    StyleName: string;
    Animated: boolean;
    Applied: boolean;
    Seed: number;
    SampledItemIds?: string[];
    PoolCount?: number;
}

const DEFAULT_CONFIG: CoverGenerateRequestDto = {
    StyleIndex: 1,
    Animated: true,
    AnimationFormat: 'webp',
    AnimationDuration: 10,
    AnimationFps: 12,
    TitleZh: '',
    TitleEn: '',
    MainFont: 'auto',
    SubFont: 'auto',
    AccentColor: '',
    BlurSize: 50,
    ColorRatio: 0.8
};

function formatBytes(bytes: number): string {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function randomSeed(): number {
    return Math.floor(Math.random() * 2_000_000_000) + 1;
}

export default function LibraryCoverDialog({
    open,
    libraries,
    initialLibraryId,
    onClose,
    onApplied
}: LibraryCoverDialogProps) {
    const [ selectedLibraryId, setSelectedLibraryId ] = useState<string>('');
    const [ catalog, setCatalog ] = useState<CoverCatalogDto | null>(null);
    const [ config, setConfig ] = useState<CoverGenerateRequestDto>(DEFAULT_CONFIG);
    const [ loadingMeta, setLoadingMeta ] = useState(false);
    const [ rendering, setRendering ] = useState<'preview' | 'generate' | null>(null);
    const [ result, setResult ] = useState<CoverGenerateResultDto | null>(null);
    const [ error, setError ] = useState<string | null>(null);
    const [ notice, setNotice ] = useState<string | null>(null);
    const seenItemIdsRef = useRef<string[]>([]);

    const activeLibrary = useMemo(
        () => libraries.find((lib) => lib.id === selectedLibraryId) || libraries[0],
        [ libraries, selectedLibraryId ]
    );

    const activeStyle = useMemo(
        () => catalog?.Styles.find((s) => s.Index === config.StyleIndex) || catalog?.Styles[0] || null,
        [ catalog, config.StyleIndex ]
    );

    useEffect(() => {
        if (!open) return;
        const targetId = initialLibraryId || libraries[0]?.id || '';
        setSelectedLibraryId(targetId);
        setResult(null);
        setError(null);
        setNotice(null);
    }, [ open, initialLibraryId, libraries ]);

    // Load 16 styles & font presets once when dialog opens.
    useEffect(() => {
        if (!open || catalog) return;
        let cancelled = false;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) return;

        setLoadingMeta(true);
        apiClient
            .getJSON(apiClient.getUrl('Ferrofin/LibraryCover/Styles'))
            .then((data: CoverCatalogDto) => {
                if (!cancelled) {
                    setCatalog(data);
                }
            })
            .catch(() => {
                if (!cancelled) {
                    setError('无法加载封面风格目录，请确认已以管理员身份登录');
                }
            })
            .finally(() => {
                if (!cancelled) {
                    setLoadingMeta(false);
                }
            });

        return () => {
            cancelled = true;
        };
    }, [ open, catalog ]);

    // Load saved per-library config whenever selected library changes.
    useEffect(() => {
        if (!open || !selectedLibraryId) return;
        let cancelled = false;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) return;

        setResult(null);
        setError(null);
        setNotice(null);
        seenItemIdsRef.current = [];
        apiClient
            .getJSON(apiClient.getUrl(`Ferrofin/LibraryCover/${encodeURIComponent(selectedLibraryId)}/Config`))
            .then((saved: CoverGenerateRequestDto) => {
                if (!cancelled) {
                    setConfig({
                        ...DEFAULT_CONFIG,
                        ...saved,
                        TitleZh: saved.TitleZh ?? '',
                        TitleEn: saved.TitleEn ?? '',
                        AccentColor: saved.AccentColor ?? ''
                    });
                }
            })
            .catch(() => {
                if (!cancelled) {
                    setConfig(DEFAULT_CONFIG);
                }
            });

        return () => {
            cancelled = true;
        };
    }, [ open, selectedLibraryId ]);

    const buildPayload = useCallback((
        overrideSeed?: number,
        excludeItemIds?: string[],
        pinItemIds?: string[]
    ): CoverGenerateRequestDto => {
        const payload: CoverGenerateRequestDto = {
            StyleIndex: config.StyleIndex,
            Animated: config.Animated,
            AnimationFormat: config.AnimationFormat,
            AnimationDuration: config.AnimationDuration,
            AnimationFps: config.AnimationFps,
            MainFont: config.MainFont || 'auto',
            SubFont: config.SubFont || 'auto',
            BlurSize: config.BlurSize,
            ColorRatio: config.ColorRatio
        };
        const titleZh = (config.TitleZh || '').trim();
        if (titleZh) payload.TitleZh = titleZh;
        const titleEn = (config.TitleEn || '').trim();
        if (titleEn) payload.TitleEn = titleEn;
        const accent = (config.AccentColor || '').trim();
        if (accent) payload.AccentColor = accent;
        const seed = overrideSeed ?? config.Seed;
        if (seed !== undefined) payload.Seed = seed;
        if (excludeItemIds && excludeItemIds.length > 0) {
            payload.ExcludeItemIds = excludeItemIds;
        }
        if (pinItemIds && pinItemIds.length > 0) {
            payload.PinItemIds = pinItemIds;
        }
        return payload;
    }, [ config ]);

    const runAction = useCallback(async (
        action: 'preview' | 'generate',
        options?: { seed?: number; shuffle?: boolean }
    ) => {
        if (!selectedLibraryId) return;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) return;

        setRendering(action);
        setError(null);
        setNotice(null);

        const endpoint = action === 'preview' ? 'Preview' : 'Generate';
        try {
            let excludeItemIds: string[] | undefined;
            let pinItemIds: string[] | undefined;

            if (options?.shuffle) {
                const lastBatch = result?.SampledItemIds || [];
                const poolCount = result?.PoolCount || 0;
                const combined = Array.from(new Set([ ...seenItemIdsRef.current, ...lastBatch ]));
                if (poolCount > 0 && combined.length >= poolCount) {
                    // Cycled through the entire pool; start a fresh cycle excluding only the immediately shown batch.
                    seenItemIdsRef.current = [ ...lastBatch ];
                } else {
                    seenItemIdsRef.current = combined;
                }
                excludeItemIds = seenItemIdsRef.current;
            } else if (result?.SampledItemIds && result.SampledItemIds.length > 0) {
                pinItemIds = result.SampledItemIds;
            }

            const payload = buildPayload(options?.seed, excludeItemIds, pinItemIds);
            const data = await apiClient.ajax({
                type: 'POST',
                url: apiClient.getUrl(
                    `Ferrofin/LibraryCover/${encodeURIComponent(selectedLibraryId)}/${endpoint}`
                ),
                data: JSON.stringify(payload),
                contentType: 'application/json',
                dataType: 'json'
            }) as CoverGenerateResultDto;

            if (data.SampledItemIds && data.SampledItemIds.length > 0) {
                seenItemIdsRef.current = Array.from(
                    new Set([ ...seenItemIdsRef.current, ...data.SampledItemIds ])
                );
            }
            setResult(data);
            setConfig((prev) => ({ ...prev, Seed: data.Seed }));
            if (action === 'generate' && data.Applied) {
                setNotice(
                    `已生成并应用「${data.StyleName}」${data.Animated ? '动态' : '静态'}封面`
                    + `（${data.MimeType.replace('image/', '').toUpperCase()} · ${formatBytes(data.SizeBytes)}）`
                );
                onApplied?.(selectedLibraryId);
            }
        } catch (err) {
            let msg = action === 'preview' ? '预览生成失败' : '封面生成并应用失败';
            if (err && typeof err === 'object' && 'text' in err && typeof (err as Response).text === 'function') {
                try {
                    const body = await (err as Response).text();
                    if (body && body.length < 300) {
                        msg = `${msg}：${body}`;
                    }
                } catch {
                    /* ignore body parse error */
                }
            }
            setError(msg);
        } finally {
            setRendering(null);
        }
    }, [ selectedLibraryId, result, buildPayload, onApplied ]);

    const onShufflePreview = useCallback(() => {
        const nextSeed = randomSeed();
        setConfig((prev) => ({ ...prev, Seed: nextSeed }));
        void runAction('preview', { seed: nextSeed, shuffle: true });
    }, [ runAction ]);

    const previewSrc = result ? `data:${result.MimeType};base64,${result.DataBase64}` : null;

    return (
        <Dialog
            open={open}
            onClose={rendering ? undefined : onClose}
            maxWidth='lg'
            fullWidth
        >
            <DialogTitle>
                <Stack direction='row' alignItems='center' justifyContent='space-between' spacing={1} flexWrap='wrap'>
                    <Stack direction='row' alignItems='center' spacing={1}>
                        <AutoAwesomeIcon color='primary' />
                        <Typography variant='h2' component='span'>
                            动态媒体库封面生成器
                        </Typography>
                    </Stack>
                    {activeLibrary && libraries.length <= 1 && (
                        <Chip size='small' color='primary' variant='outlined' label={activeLibrary.name} />
                    )}
                </Stack>
            </DialogTitle>

            <DialogContent dividers>
                <Stack spacing={2.5}>
                    {libraries.length > 1 && (
                        <FormControl fullWidth size='small'>
                            <InputLabel id='cover-library-select-label'>目标媒体库</InputLabel>
                            <Select
                                labelId='cover-library-select-label'
                                value={selectedLibraryId}
                                label='目标媒体库'
                                disabled={Boolean(rendering)}
                                onChange={(e) => setSelectedLibraryId(String(e.target.value))}
                            >
                                {libraries.map((lib) => (
                                    <MenuItem key={lib.id} value={lib.id}>
                                        {lib.name}
                                    </MenuItem>
                                ))}
                            </Select>
                        </FormControl>
                    )}

                    {/* Style Picker Grid */}
                    <Box>
                        <Stack direction='row' alignItems='center' justifyContent='space-between' mb={1}>
                            <Typography variant='subtitle1' fontWeight={600}>
                                选择封面风格（共 {catalog?.Styles.length ?? 16} 套）
                            </Typography>
                            {activeStyle && (
                                <Typography variant='caption' color='text.secondary'>
                                    动效：{activeStyle.Motion}
                                </Typography>
                            )}
                        </Stack>

                        {loadingMeta ? (
                            <Stack direction='row' alignItems='center' spacing={1} py={2}>
                                <CircularProgress size={20} />
                                <Typography variant='body2' color='text.secondary'>正在加载风格目录…</Typography>
                            </Stack>
                        ) : (
                            <Box
                                sx={{
                                    display: 'grid',
                                    gridTemplateColumns: {
                                        xs: 'repeat(2, minmax(0, 1fr))',
                                        sm: 'repeat(4, minmax(0, 1fr))',
                                        md: 'repeat(8, minmax(0, 1fr))'
                                    },
                                    gap: 1
                                }}
                            >
                                {(catalog?.Styles || []).map((style) => {
                                    const selected = style.Index === config.StyleIndex;
                                    return (
                                        <Paper
                                            key={style.Index}
                                            variant='outlined'
                                            onClick={() => {
                                                if (!rendering) {
                                                    setConfig((prev) => ({ ...prev, StyleIndex: style.Index }));
                                                }
                                            }}
                                            sx={{
                                                p: 1,
                                                cursor: rendering ? 'default' : 'pointer',
                                                borderWidth: selected ? 2 : 1,
                                                borderColor: selected ? 'primary.main' : 'divider',
                                                bgcolor: selected ? 'action.selected' : 'background.paper',
                                                transition: 'border-color 120ms ease, background-color 120ms ease',
                                                '&:hover': rendering ? {} : { borderColor: 'primary.light' }
                                            }}
                                        >
                                            <Stack spacing={0.5}>
                                                <Stack direction='row' alignItems='center' justifyContent='space-between'>
                                                    <Typography variant='body2' fontWeight={700} noWrap>
                                                        {style.Index}. {style.Name}
                                                    </Typography>
                                                </Stack>
                                                <Typography variant='caption' color='text.secondary' noWrap>
                                                    {style.Poster ? '竖版海报' : '横版剧照'} · {style.Slots}图
                                                </Typography>
                                            </Stack>
                                        </Paper>
                                    );
                                })}
                            </Box>
                        )}
                        {activeStyle && (
                            <Typography variant='caption' color='text.secondary' sx={{ display: 'block', mt: 0.75 }}>
                                「{activeStyle.Name}」：{activeStyle.Description}
                            </Typography>
                        )}
                    </Box>

                    <Divider />

                    {/* Two-column preview + controls */}
                    <Box
                        sx={{
                            display: 'grid',
                            gridTemplateColumns: { xs: '1fr', md: '1.2fr 1fr' },
                            gap: 2.5,
                            alignItems: 'start'
                        }}
                    >
                        {/* Preview Area */}
                        <Stack spacing={1.5}>
                            <Paper
                                variant='outlined'
                                sx={{
                                    position: 'relative',
                                    width: '100%',
                                    aspectRatio: '16 / 9',
                                    overflow: 'hidden',
                                    display: 'flex',
                                    alignItems: 'center',
                                    justifyContent: 'center',
                                    bgcolor: 'action.hover',
                                    borderRadius: 1.5
                                }}
                            >
                                {previewSrc ? (
                                    <Box
                                        component='img'
                                        src={previewSrc}
                                        alt='封面预览'
                                        sx={{
                                            width: '100%',
                                            height: '100%',
                                            objectFit: 'cover',
                                            display: 'block'
                                        }}
                                    />
                                ) : (
                                    <Stack alignItems='center' spacing={1} px={2} textAlign='center'>
                                        <AutoAwesomeIcon sx={{ fontSize: 40, opacity: 0.5 }} />
                                        <Typography variant='body2' color='text.secondary'>
                                            点击「快速预览」查看构图，或直接点击「生成并应用」生成最终{config.Animated ? '动态' : '静态'}封面
                                        </Typography>
                                    </Stack>
                                )}

                                {rendering && (
                                    <Box
                                        sx={{
                                            position: 'absolute',
                                            inset: 0,
                                            bgcolor: 'rgba(0, 0, 0, 0.55)',
                                            display: 'flex',
                                            flexDirection: 'column',
                                            alignItems: 'center',
                                            justifyContent: 'center',
                                            gap: 1.5,
                                            color: '#fff',
                                            px: 2,
                                            textAlign: 'center'
                                        }}
                                    >
                                        <CircularProgress color='inherit' size={36} />
                                        <Typography variant='body2'>
                                            {rendering === 'preview'
                                                ? '正在采样库内海报并渲染预览帧…'
                                                : config.Animated
                                                    ? '正在渲染动态封面帧并编码，可能需要 15–45 秒…'
                                                    : '正在渲染 1080p 高清静态封面…'}
                                        </Typography>
                                    </Box>
                                )}
                            </Paper>

                            <Stack direction='row' spacing={1} alignItems='center' flexWrap='wrap'>
                                <Button
                                    size='small'
                                    variant='outlined'
                                    startIcon={<RefreshIcon />}
                                    disabled={Boolean(rendering) || !selectedLibraryId}
                                    onClick={() => void runAction('preview')}
                                >
                                    快速预览
                                </Button>
                                <Button
                                    size='small'
                                    variant='outlined'
                                    startIcon={<ShuffleIcon />}
                                    disabled={Boolean(rendering) || !selectedLibraryId}
                                    onClick={onShufflePreview}
                                >
                                    换一批素材
                                </Button>
                                {result && (
                                    <Chip
                                        size='small'
                                        variant='outlined'
                                        label={
                                            `${result.StyleName} · ${result.MimeType.replace('image/', '').toUpperCase()}`
                                            + ` · ${formatBytes(result.SizeBytes)}`
                                            + ` · 采样 ${result.SourceCount}${result.PoolCount ? `/${result.PoolCount}` : ''} 部`
                                        }
                                    />
                                )}
                            </Stack>

                            {notice && (
                                <Alert icon={<CheckCircleIcon fontSize='inherit' />} severity='success'>
                                    {notice}
                                </Alert>
                            )}
                            {error && (
                                <Alert severity='error'>{error}</Alert>
                            )}
                        </Stack>

                        {/* Parameter Controls */}
                        <Stack spacing={1.75}>
                            <Stack direction='row' alignItems='center' justifyContent='space-between'>
                                <FormControlLabel
                                    control={
                                        <Switch
                                            checked={config.Animated}
                                            disabled={Boolean(rendering)}
                                            onChange={(e) => setConfig((prev) => ({ ...prev, Animated: e.target.checked }))}
                                        />
                                    }
                                    label='生成动态封面（关闭则为 1080p 静态图）'
                                />
                            </Stack>

                            {config.Animated && (
                                <Stack spacing={1.5} sx={{ pl: 1, borderLeft: '2px solid', borderColor: 'divider' }}>
                                    <FormControl size='small' fullWidth>
                                        <InputLabel id='cover-anim-format-label'>动图格式</InputLabel>
                                        <Select
                                            labelId='cover-anim-format-label'
                                            value={config.AnimationFormat}
                                            label='动图格式'
                                            disabled={Boolean(rendering)}
                                            onChange={(e) => setConfig((prev) => ({
                                                ...prev,
                                                AnimationFormat: String(e.target.value)
                                            }))}
                                        >
                                            <MenuItem value='webp'>Animated WebP（推荐 · 高画质小体积）</MenuItem>
                                            <MenuItem value='gif'>GIF 动图（全客户端通用）</MenuItem>
                                        </Select>
                                    </FormControl>

                                    <Stack direction='row' spacing={2}>
                                        <Box flex={1}>
                                            <Typography variant='caption' color='text.secondary'>
                                                循环时长：{config.AnimationDuration} 秒
                                            </Typography>
                                            <Slider
                                                size='small'
                                                min={4}
                                                max={20}
                                                step={1}
                                                disabled={Boolean(rendering)}
                                                value={config.AnimationDuration}
                                                onChange={(_, v) => setConfig((prev) => ({
                                                    ...prev,
                                                    AnimationDuration: Number(v)
                                                }))}
                                            />
                                        </Box>
                                        <Box flex={1}>
                                            <Typography variant='caption' color='text.secondary'>
                                                帧率：{config.AnimationFps} FPS
                                            </Typography>
                                            <Slider
                                                size='small'
                                                min={8}
                                                max={20}
                                                step={1}
                                                disabled={Boolean(rendering)}
                                                value={config.AnimationFps}
                                                onChange={(_, v) => setConfig((prev) => ({
                                                    ...prev,
                                                    AnimationFps: Number(v)
                                                }))}
                                            />
                                        </Box>
                                    </Stack>
                                </Stack>
                            )}

                            <Stack direction={{ xs: 'column', sm: 'row' }} spacing={1.5}>
                                <TextField
                                    size='small'
                                    fullWidth
                                    label='主标题（留空使用媒体库名）'
                                    placeholder={activeLibrary?.name || '媒体库'}
                                    disabled={Boolean(rendering)}
                                    value={config.TitleZh || ''}
                                    onChange={(e) => setConfig((prev) => ({ ...prev, TitleZh: e.target.value }))}
                                />
                                <TextField
                                    size='small'
                                    fullWidth
                                    label='副标题 / 英文名（可选）'
                                    placeholder='例如 MOVIES / ANIME'
                                    disabled={Boolean(rendering)}
                                    value={config.TitleEn || ''}
                                    onChange={(e) => setConfig((prev) => ({ ...prev, TitleEn: e.target.value }))}
                                />
                            </Stack>

                            <Stack direction={{ xs: 'column', sm: 'row' }} spacing={1.5}>
                                <FormControl size='small' fullWidth>
                                    <InputLabel id='cover-main-font-label'>主标题字体</InputLabel>
                                    <Select
                                        labelId='cover-main-font-label'
                                        value={config.MainFont}
                                        label='主标题字体'
                                        disabled={Boolean(rendering)}
                                        onChange={(e) => setConfig((prev) => ({
                                            ...prev,
                                            MainFont: String(e.target.value)
                                        }))}
                                    >
                                        {(catalog?.Fonts || [ { Key: 'auto', Label: '跟随风格默认', Cjk: true } ]).map((f) => (
                                            <MenuItem key={f.Key} value={f.Key}>
                                                {f.Label}
                                            </MenuItem>
                                        ))}
                                    </Select>
                                </FormControl>
                                <FormControl size='small' fullWidth>
                                    <InputLabel id='cover-sub-font-label'>副标题字体</InputLabel>
                                    <Select
                                        labelId='cover-sub-font-label'
                                        value={config.SubFont}
                                        label='副标题字体'
                                        disabled={Boolean(rendering)}
                                        onChange={(e) => setConfig((prev) => ({
                                            ...prev,
                                            SubFont: String(e.target.value)
                                        }))}
                                    >
                                        {(catalog?.Fonts || [ { Key: 'auto', Label: '跟随风格默认', Cjk: true } ]).map((f) => (
                                            <MenuItem key={f.Key} value={f.Key}>
                                                {f.Label}
                                            </MenuItem>
                                        ))}
                                    </Select>
                                </FormControl>
                            </Stack>

                            <Stack direction='row' spacing={1.5} alignItems='center'>
                                <TextField
                                    size='small'
                                    fullWidth
                                    label='主题色（可选 #RRGGBB，留空自动取图配色）'
                                    placeholder='自动配色'
                                    disabled={Boolean(rendering)}
                                    value={config.AccentColor || ''}
                                    onChange={(e) => setConfig((prev) => ({ ...prev, AccentColor: e.target.value }))}
                                />
                                <Box
                                    component='input'
                                    type='color'
                                    disabled={Boolean(rendering)}
                                    value={/^#[0-9a-fA-F]{6}$/.test(config.AccentColor || '') ? config.AccentColor : '#2a8f9d'}
                                    onChange={(e: React.ChangeEvent<HTMLInputElement>) => setConfig((prev) => ({
                                        ...prev,
                                        AccentColor: e.target.value
                                    }))}
                                    sx={{
                                        width: 40,
                                        height: 36,
                                        p: 0.25,
                                        border: '1px solid',
                                        borderColor: 'divider',
                                        borderRadius: 1,
                                        bgcolor: 'transparent',
                                        cursor: 'pointer'
                                    }}
                                />
                                {config.AccentColor && (
                                    <Button
                                        size='small'
                                        disabled={Boolean(rendering)}
                                        onClick={() => setConfig((prev) => ({ ...prev, AccentColor: '' }))}
                                    >
                                        自动
                                    </Button>
                                )}
                            </Stack>

                            <Stack direction='row' spacing={2}>
                                <Box flex={1}>
                                    <Typography variant='caption' color='text.secondary'>
                                        背景模糊：{config.BlurSize}
                                    </Typography>
                                    <Slider
                                        size='small'
                                        min={0}
                                        max={100}
                                        step={5}
                                        disabled={Boolean(rendering)}
                                        value={config.BlurSize}
                                        onChange={(_, v) => setConfig((prev) => ({ ...prev, BlurSize: Number(v) }))}
                                    />
                                </Box>
                                <Box flex={1}>
                                    <Typography variant='caption' color='text.secondary'>
                                        色调融合：{Math.round(config.ColorRatio * 100)}%
                                    </Typography>
                                    <Slider
                                        size='small'
                                        min={0}
                                        max={1}
                                        step={0.05}
                                        disabled={Boolean(rendering)}
                                        value={config.ColorRatio}
                                        onChange={(_, v) => setConfig((prev) => ({ ...prev, ColorRatio: Number(v) }))}
                                    />
                                </Box>
                            </Stack>
                        </Stack>
                    </Box>
                </Stack>
            </DialogContent>

            <DialogActions sx={{ px: 3, py: 1.75 }}>
                <Button onClick={onClose} disabled={Boolean(rendering)}>
                    关闭
                </Button>
                <Button
                    variant='contained'
                    startIcon={<AutoAwesomeIcon />}
                    disabled={Boolean(rendering) || !selectedLibraryId}
                    onClick={() => void runAction('generate')}
                >
                    {rendering === 'generate'
                        ? '正在生成并应用…'
                        : config.Animated
                            ? '生成动态封面并应用'
                            : '生成静态封面并应用'}
                </Button>
            </DialogActions>
        </Dialog>
    );
}
