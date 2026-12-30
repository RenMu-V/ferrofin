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
import ScheduleIcon from '@mui/icons-material/Schedule';
import ShuffleIcon from '@mui/icons-material/Shuffle';
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import globalize from 'lib/globalize';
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
    AutoRotateDays?: number;
    LastRotatedAt?: string;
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
    ColorRatio: 0.8,
    AutoRotateDays: 0
};

const AUTO_ROTATE_OPTIONS: { days: number; key: string }[] = [
    { days: 0, key: 'FerrofinCoverRotateOff' },
    { days: 1, key: 'FerrofinCoverRotate1d' },
    { days: 3, key: 'FerrofinCoverRotate3d' },
    { days: 7, key: 'FerrofinCoverRotate7d' },
    { days: 30, key: 'FerrofinCoverRotate30d' }
];

function formatDateTime(iso?: string): string {
    if (!iso) return '';
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return '';
    return d.toLocaleString(undefined, {
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit'
    });
}

function formatNextRotation(lastIso: string | undefined, days: number): string {
    if (!lastIso || days <= 0) return '';
    const d = new Date(lastIso);
    if (Number.isNaN(d.getTime())) return '';
    return formatDateTime(new Date(d.getTime() + days * 86_400_000).toISOString());
}

const FONT_I18N_KEYS: Record<string, string> = {
    auto: 'FerrofinCoverFontAuto',
    glowbold: 'FerrofinCoverFontGlowBold',
    glowheavy: 'FerrofinCoverFontGlowHeavy',
    serifblack: 'FerrofinCoverFontSerifBlack',
    smiley: 'FerrofinCoverFontSmiley',
    interbold: 'FerrofinCoverFontInterBold',
    interblack: 'FerrofinCoverFontInterBlack',
    intersemi: 'FerrofinCoverFontInterSemi',
    dmserif: 'FerrofinCoverFontDmSerif'
};

function translateOrFallback(key: string, fallback: string): string {
    const translated = globalize.translate(key);
    return translated && translated !== key ? translated : fallback;
}

function getStyleName(index: number, fallback: string): string {
    return translateOrFallback(`FerrofinCoverStyle${index}Name`, fallback);
}

function getStyleDesc(index: number, fallback: string): string {
    return translateOrFallback(`FerrofinCoverStyle${index}Desc`, fallback);
}

function getStyleMotion(index: number, fallback: string): string {
    return translateOrFallback(`FerrofinCoverStyle${index}Motion`, fallback);
}

function getFontLabel(key: string, fallback: string): string {
    const i18nKey = FONT_I18N_KEYS[key];
    return i18nKey ? translateOrFallback(i18nKey, fallback) : fallback;
}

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
    const [ savingSchedule, setSavingSchedule ] = useState(false);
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
                    setError(globalize.translate('FerrofinCoverCatalogLoadError'));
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
                        AccentColor: saved.AccentColor ?? '',
                        AutoRotateDays: saved.AutoRotateDays ?? 0,
                        LastRotatedAt: saved.LastRotatedAt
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
            ColorRatio: config.ColorRatio,
            AutoRotateDays: config.AutoRotateDays ?? 0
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
            setConfig((prev) => ({
                ...prev,
                Seed: data.Seed,
                ...(action === 'generate' && data.Applied ? { LastRotatedAt: new Date().toISOString() } : {})
            }));
            if (action === 'generate' && data.Applied) {
                const styleDisplayName = getStyleName(data.StyleIndex, data.StyleName);
                setNotice(
                    globalize.translate(
                        data.Animated ? 'FerrofinCoverAppliedNoticeAnimated' : 'FerrofinCoverAppliedNoticeStatic',
                        styleDisplayName,
                        data.MimeType.replace('image/', '').toUpperCase(),
                        formatBytes(data.SizeBytes)
                    )
                );
                onApplied?.(selectedLibraryId);
            }
        } catch (err) {
            let msg = globalize.translate(
                action === 'preview' ? 'FerrofinCoverPreviewFailed' : 'FerrofinCoverGenerateFailed'
            );
            if (err && typeof err === 'object' && 'text' in err && typeof (err as Response).text === 'function') {
                try {
                    const body = await (err as Response).text();
                    if (body && body.length < 300) {
                        msg = globalize.translate('FerrofinCoverErrorDetail', msg, body);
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

    const saveSchedule = useCallback(async () => {
        if (!selectedLibraryId) return;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) return;

        setSavingSchedule(true);
        setError(null);
        setNotice(null);
        try {
            const saved = await apiClient.ajax({
                type: 'POST',
                url: apiClient.getUrl(
                    `Ferrofin/LibraryCover/${encodeURIComponent(selectedLibraryId)}/Config`
                ),
                data: JSON.stringify(buildPayload()),
                contentType: 'application/json',
                dataType: 'json'
            }) as CoverGenerateRequestDto;
            setConfig((prev) => ({
                ...prev,
                AutoRotateDays: saved.AutoRotateDays ?? 0,
                LastRotatedAt: saved.LastRotatedAt
            }));
            const days = saved.AutoRotateDays ?? 0;
            setNotice(
                days > 0
                    ? globalize.translate('FerrofinCoverRotateSavedOn', days)
                    : globalize.translate('FerrofinCoverRotateSavedOff')
            );
        } catch (err) {
            let msg = globalize.translate('FerrofinCoverRotateSaveFailed');
            if (err && typeof err === 'object' && 'text' in err && typeof (err as Response).text === 'function') {
                try {
                    const body = await (err as Response).text();
                    if (body && body.length < 300) {
                        msg = globalize.translate('FerrofinCoverErrorDetail', msg, body);
                    }
                } catch {
                    /* ignore */
                }
            }
            setError(msg);
        } finally {
            setSavingSchedule(false);
        }
    }, [ selectedLibraryId, buildPayload ]);

    const busy = Boolean(rendering) || savingSchedule;
    const autoRotateDays = config.AutoRotateDays ?? 0;
    const lastRotatedLabel = formatDateTime(config.LastRotatedAt);
    const nextRotatedLabel = formatNextRotation(config.LastRotatedAt, autoRotateDays);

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
                            {globalize.translate('FerrofinCoverDialogTitle')}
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
                            <InputLabel id='cover-library-select-label'>
                                {globalize.translate('FerrofinCoverTargetLibrary')}
                            </InputLabel>
                            <Select
                                labelId='cover-library-select-label'
                                value={selectedLibraryId}
                                label={globalize.translate('FerrofinCoverTargetLibrary')}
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
                                {globalize.translate('FerrofinCoverStyleHeading', catalog?.Styles.length ?? 16)}
                            </Typography>
                            {activeStyle && (
                                <Typography variant='caption' color='text.secondary'>
                                    {globalize.translate(
                                        'FerrofinCoverMotionLabel',
                                        getStyleMotion(activeStyle.Index, activeStyle.Motion)
                                    )}
                                </Typography>
                            )}
                        </Stack>

                        {loadingMeta ? (
                            <Stack direction='row' alignItems='center' spacing={1} py={2}>
                                <CircularProgress size={20} />
                                <Typography variant='body2' color='text.secondary'>
                                    {globalize.translate('FerrofinCoverLoadingCatalog')}
                                </Typography>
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
                                                        {style.Index}. {getStyleName(style.Index, style.Name)}
                                                    </Typography>
                                                </Stack>
                                                <Typography variant='caption' color='text.secondary' noWrap>
                                                    {globalize.translate(
                                                        'FerrofinCoverSlotsMeta',
                                                        globalize.translate(style.Poster ? 'FerrofinCoverPosterTag' : 'FerrofinCoverBackdropTag'),
                                                        style.Slots
                                                    )}
                                                </Typography>
                                            </Stack>
                                        </Paper>
                                    );
                                })}
                            </Box>
                        )}
                        {activeStyle && (
                            <Typography variant='caption' color='text.secondary' sx={{ display: 'block', mt: 0.75 }}>
                                {globalize.translate(
                                    'FerrofinCoverStyleSummary',
                                    getStyleName(activeStyle.Index, activeStyle.Name),
                                    getStyleDesc(activeStyle.Index, activeStyle.Description)
                                )}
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
                                        alt={globalize.translate('FerrofinCoverPreviewAlt')}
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
                                            {globalize.translate(
                                                config.Animated ? 'FerrofinCoverEmptyHintAnimated' : 'FerrofinCoverEmptyHintStatic'
                                            )}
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
                                                ? globalize.translate('FerrofinCoverRenderingPreview')
                                                : config.Animated
                                                    ? globalize.translate('FerrofinCoverRenderingAnimated')
                                                    : globalize.translate('FerrofinCoverRenderingStatic')}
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
                                    {globalize.translate('FerrofinCoverPreviewButton')}
                                </Button>
                                <Button
                                    size='small'
                                    variant='outlined'
                                    startIcon={<ShuffleIcon />}
                                    disabled={Boolean(rendering) || !selectedLibraryId}
                                    onClick={onShufflePreview}
                                >
                                    {globalize.translate('FerrofinCoverShuffleButton')}
                                </Button>
                                {result && (
                                    <Chip
                                        size='small'
                                        variant='outlined'
                                        label={globalize.translate(
                                            'FerrofinCoverSampleChip',
                                            getStyleName(result.StyleIndex, result.StyleName),
                                            result.MimeType.replace('image/', '').toUpperCase(),
                                            formatBytes(result.SizeBytes),
                                            `${result.SourceCount}${result.PoolCount ? `/${result.PoolCount}` : ''}`
                                        )}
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
                                    label={globalize.translate('FerrofinCoverAnimatedSwitch')}
                                />
                            </Stack>

                            {config.Animated && (
                                <Stack spacing={1.5} sx={{ pl: 1, borderLeft: '2px solid', borderColor: 'divider' }}>
                                    <FormControl size='small' fullWidth>
                                        <InputLabel id='cover-anim-format-label'>
                                            {globalize.translate('FerrofinCoverFormatLabel')}
                                        </InputLabel>
                                        <Select
                                            labelId='cover-anim-format-label'
                                            value={config.AnimationFormat}
                                            label={globalize.translate('FerrofinCoverFormatLabel')}
                                            disabled={Boolean(rendering)}
                                            onChange={(e) => setConfig((prev) => ({
                                                ...prev,
                                                AnimationFormat: String(e.target.value)
                                            }))}
                                        >
                                            <MenuItem value='webp'>{globalize.translate('FerrofinCoverFormatWebp')}</MenuItem>
                                            <MenuItem value='gif'>{globalize.translate('FerrofinCoverFormatGif')}</MenuItem>
                                        </Select>
                                    </FormControl>

                                    <Stack direction='row' spacing={2}>
                                        <Box flex={1}>
                                            <Typography variant='caption' color='text.secondary'>
                                                {globalize.translate('FerrofinCoverDurationLabel', config.AnimationDuration)}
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
                                                {globalize.translate('FerrofinCoverFpsLabel', config.AnimationFps)}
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
                                    label={globalize.translate('FerrofinCoverTitleZhLabel')}
                                    placeholder={activeLibrary?.name || globalize.translate('FerrofinCoverTitleZhPlaceholder')}
                                    disabled={Boolean(rendering)}
                                    value={config.TitleZh || ''}
                                    onChange={(e) => setConfig((prev) => ({ ...prev, TitleZh: e.target.value }))}
                                />
                                <TextField
                                    size='small'
                                    fullWidth
                                    label={globalize.translate('FerrofinCoverTitleEnLabel')}
                                    placeholder={globalize.translate('FerrofinCoverTitleEnPlaceholder')}
                                    disabled={Boolean(rendering)}
                                    value={config.TitleEn || ''}
                                    onChange={(e) => setConfig((prev) => ({ ...prev, TitleEn: e.target.value }))}
                                />
                            </Stack>

                            <Stack direction={{ xs: 'column', sm: 'row' }} spacing={1.5}>
                                <FormControl size='small' fullWidth>
                                    <InputLabel id='cover-main-font-label'>
                                        {globalize.translate('FerrofinCoverMainFontLabel')}
                                    </InputLabel>
                                    <Select
                                        labelId='cover-main-font-label'
                                        value={config.MainFont}
                                        label={globalize.translate('FerrofinCoverMainFontLabel')}
                                        disabled={Boolean(rendering)}
                                        onChange={(e) => setConfig((prev) => ({
                                            ...prev,
                                            MainFont: String(e.target.value)
                                        }))}
                                    >
                                        {(catalog?.Fonts || [ { Key: 'auto', Label: globalize.translate('FerrofinCoverFontAuto'), Cjk: true } ]).map((f) => (
                                            <MenuItem key={f.Key} value={f.Key}>
                                                {getFontLabel(f.Key, f.Label)}
                                            </MenuItem>
                                        ))}
                                    </Select>
                                </FormControl>
                                <FormControl size='small' fullWidth>
                                    <InputLabel id='cover-sub-font-label'>
                                        {globalize.translate('FerrofinCoverSubFontLabel')}
                                    </InputLabel>
                                    <Select
                                        labelId='cover-sub-font-label'
                                        value={config.SubFont}
                                        label={globalize.translate('FerrofinCoverSubFontLabel')}
                                        disabled={Boolean(rendering)}
                                        onChange={(e) => setConfig((prev) => ({
                                            ...prev,
                                            SubFont: String(e.target.value)
                                        }))}
                                    >
                                        {(catalog?.Fonts || [ { Key: 'auto', Label: globalize.translate('FerrofinCoverFontAuto'), Cjk: true } ]).map((f) => (
                                            <MenuItem key={f.Key} value={f.Key}>
                                                {getFontLabel(f.Key, f.Label)}
                                            </MenuItem>
                                        ))}
                                    </Select>
                                </FormControl>
                            </Stack>

                            <Stack direction='row' spacing={1.5} alignItems='center'>
                                <TextField
                                    size='small'
                                    fullWidth
                                    label={globalize.translate('FerrofinCoverAccentLabel')}
                                    placeholder={globalize.translate('FerrofinCoverAccentPlaceholder')}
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
                                        {globalize.translate('FerrofinCoverAutoButton')}
                                    </Button>
                                )}
                            </Stack>

                            <Stack direction='row' spacing={2}>
                                <Box flex={1}>
                                    <Typography variant='caption' color='text.secondary'>
                                        {globalize.translate('FerrofinCoverBlurLabel', config.BlurSize)}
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
                                        {globalize.translate('FerrofinCoverColorRatioLabel', Math.round(config.ColorRatio * 100))}
                                    </Typography>
                                    <Slider
                                        size='small'
                                        min={0}
                                        max={1}
                                        step={0.05}
                                        disabled={busy}
                                        value={config.ColorRatio}
                                        onChange={(_, v) => setConfig((prev) => ({ ...prev, ColorRatio: Number(v) }))}
                                    />
                                </Box>
                            </Stack>

                            <Divider />

                            {/* Automatic Scheduled Cover Rotation */}
                            <Stack spacing={1}>
                                <Stack direction='row' alignItems='center' justifyContent='space-between' spacing={1}>
                                    <Stack direction='row' alignItems='center' spacing={0.75}>
                                        <ScheduleIcon fontSize='small' color='primary' />
                                        <Typography variant='subtitle2' fontWeight={600}>
                                            {globalize.translate('FerrofinCoverRotateHeading')}
                                        </Typography>
                                    </Stack>
                                    <Button
                                        size='small'
                                        variant='outlined'
                                        disabled={busy || !selectedLibraryId}
                                        onClick={() => void saveSchedule()}
                                    >
                                        {savingSchedule
                                            ? globalize.translate('FerrofinCoverRotateSaving')
                                            : globalize.translate('FerrofinCoverRotateSaveButton')}
                                    </Button>
                                </Stack>

                                <Stack direction='row' spacing={0.75} flexWrap='wrap' useFlexGap>
                                    {AUTO_ROTATE_OPTIONS.map((opt) => {
                                        const selected = autoRotateDays === opt.days;
                                        return (
                                            <Button
                                                key={opt.days}
                                                size='small'
                                                variant={selected ? 'contained' : 'outlined'}
                                                color={selected ? 'primary' : 'inherit'}
                                                disabled={busy}
                                                onClick={() => setConfig((prev) => ({
                                                    ...prev,
                                                    AutoRotateDays: opt.days
                                                }))}
                                            >
                                                {globalize.translate(opt.key)}
                                            </Button>
                                        );
                                    })}
                                </Stack>

                                <Typography variant='caption' color='text.secondary'>
                                    {autoRotateDays > 0
                                        ? lastRotatedLabel
                                            ? globalize.translate(
                                                'FerrofinCoverRotateStatusScheduled',
                                                autoRotateDays,
                                                lastRotatedLabel,
                                                nextRotatedLabel
                                            )
                                            : globalize.translate('FerrofinCoverRotateStatusPending', autoRotateDays)
                                        : globalize.translate('FerrofinCoverRotateStatusOff')}
                                </Typography>
                            </Stack>
                        </Stack>
                    </Box>
                </Stack>
            </DialogContent>

            <DialogActions sx={{ px: 3, py: 1.75 }}>
                <Button onClick={onClose} disabled={busy}>
                    {globalize.translate('FerrofinCoverCloseButton')}
                </Button>
                <Button
                    variant='contained'
                    startIcon={<AutoAwesomeIcon />}
                    disabled={busy || !selectedLibraryId}
                    onClick={() => void runAction('generate')}
                >
                    {rendering === 'generate'
                        ? globalize.translate('FerrofinCoverGeneratingButton')
                        : config.Animated
                            ? globalize.translate('FerrofinCoverGenerateAnimatedButton')
                            : globalize.translate('FerrofinCoverGenerateStaticButton')}
                </Button>
            </DialogActions>
        </Dialog>
    );
}
