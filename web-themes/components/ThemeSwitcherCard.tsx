import Box from '@mui/material/Box';
import Card from '@mui/material/Card';
import CardContent from '@mui/material/CardContent';
import FormControl from '@mui/material/FormControl';
import InputLabel from '@mui/material/InputLabel';
import MenuItem from '@mui/material/MenuItem';
import Select, { type SelectChangeEvent } from '@mui/material/Select';
import Stack from '@mui/material/Stack';
import Typography from '@mui/material/Typography';
import React, { useCallback } from 'react';

import { useThemes } from 'hooks/useThemes';
import { useUserTheme } from 'hooks/useUserTheme';
import globalize from 'lib/globalize';
import { currentSettings as userSettings } from 'scripts/settings/userSettings';
import themeManager from 'scripts/themeManager';

interface QuickPreset {
    id: string;
    titleKey: string;
    subtitleKey: string;
    swatches: [string, string, string];
    previewBg: string;
    previewText: string;
    accent: string;
}

const QUICK_PRESETS: QuickPreset[] = [
    {
        id: 'cyanrose',
        titleKey: 'FerrofinThemePresetCyanRoseTitle',
        subtitleKey: 'FerrofinThemePresetCyanRoseSubtitle',
        swatches: ['#f6f8f9', '#1496a8', '#e06b92'],
        previewBg: 'linear-gradient(135deg, #f6f8f9 0%, #eaf6f8 55%, #fcebf1 100%)',
        previewText: '#1f2933',
        accent: '#1496a8'
    },
    {
        id: 'dark',
        titleKey: 'FerrofinThemePresetDarkTitle',
        subtitleKey: 'FerrofinThemePresetDarkSubtitle',
        swatches: ['#101010', '#202020', '#00a4dc'],
        previewBg: 'linear-gradient(135deg, #101010 0%, #1c2228 60%, #102a36 100%)',
        previewText: '#f3f6f8',
        accent: '#00a4dc'
    }
];

export default function ThemeSwitcherCard() {
    const { themes } = useThemes();
    const { theme, dashboardTheme } = useUserTheme();

    const applyBothThemes = useCallback((id: string) => {
        userSettings.theme(id);
        userSettings.dashboardTheme(id);
        void themeManager.setTheme(id);
    }, []);

    const onThemeChange = useCallback((event: SelectChangeEvent) => {
        const nextId = event.target.value;
        userSettings.theme(nextId);
    }, []);

    const onDashboardThemeChange = useCallback((event: SelectChangeEvent) => {
        const nextId = event.target.value;
        userSettings.dashboardTheme(nextId);
        void themeManager.setTheme(nextId);
    }, []);

    if (themes.length === 0) {
        return null;
    }

    return (
        <Card variant='outlined'>
            <CardContent>
                <Stack spacing={2.5}>
                    <Box>
                        <Typography variant='h2' sx={{ mb: 0.5 }}>
                            {globalize.translate('FerrofinThemeSwitcherTitle')}
                        </Typography>
                        <Typography variant='body2' color='text.secondary'>
                            {globalize.translate('FerrofinThemeSwitcherDesc')}
                        </Typography>
                    </Box>

                    <Stack
                        direction={{ xs: 'column', sm: 'row' }}
                        spacing={2}
                    >
                        {QUICK_PRESETS.map((preset) => {
                            const isActive = theme === preset.id && dashboardTheme === preset.id;
                            return (
                                <Box
                                    key={preset.id}
                                    role='button'
                                    tabIndex={0}
                                    onClick={() => applyBothThemes(preset.id)}
                                    onKeyDown={(e) => {
                                        if (e.key === 'Enter' || e.key === ' ') {
                                            e.preventDefault();
                                            applyBothThemes(preset.id);
                                        }
                                    }}
                                    sx={{
                                        flex: 1,
                                        p: 2,
                                        borderRadius: 2.5,
                                        cursor: 'pointer',
                                        background: preset.previewBg,
                                        color: preset.previewText,
                                        border: isActive
                                            ? `2px solid ${preset.accent}`
                                            : '1px solid rgba(127, 140, 152, 0.28)',
                                        boxShadow: isActive
                                            ? `0 6px 20px ${preset.accent}33`
                                            : 'none',
                                        transition: 'transform 0.16s ease, box-shadow 0.16s ease, border-color 0.16s ease',
                                        '&:hover': {
                                            transform: 'translateY(-1px)'
                                        }
                                    }}
                                >
                                    <Stack direction='row' alignItems='center' justifyContent='space-between' spacing={1}>
                                        <Typography variant='subtitle1' sx={{ fontWeight: 700, color: 'inherit' }}>
                                            {globalize.translate(preset.titleKey)}
                                        </Typography>
                                        <Stack direction='row' spacing={0.75} alignItems='center'>
                                            {preset.swatches.map((hex) => (
                                                <Box
                                                    key={hex}
                                                    sx={{
                                                        width: 14,
                                                        height: 14,
                                                        borderRadius: '50%',
                                                        backgroundColor: hex,
                                                        border: '1px solid rgba(128, 128, 128, 0.35)'
                                                    }}
                                                />
                                            ))}
                                        </Stack>
                                    </Stack>
                                    <Typography
                                        variant='body2'
                                        sx={{
                                            mt: 0.5,
                                            opacity: 0.8,
                                            color: 'inherit'
                                        }}
                                    >
                                        {isActive
                                            ? globalize.translate('FerrofinThemePresetActive', globalize.translate(preset.subtitleKey))
                                            : globalize.translate(preset.subtitleKey)}
                                    </Typography>
                                </Box>
                            );
                        })}
                    </Stack>

                    <Stack
                        direction={{ xs: 'column', sm: 'row' }}
                        spacing={2}
                    >
                        <FormControl fullWidth>
                            <InputLabel id='branding-theme-label'>
                                {globalize.translate('LabelTheme')}
                            </InputLabel>
                            <Select
                                labelId='branding-theme-label'
                                value={theme}
                                onChange={onThemeChange}
                            >
                                {themes.map(({ id, name }) => (
                                    <MenuItem key={id} value={id}>
                                        {name}
                                    </MenuItem>
                                ))}
                            </Select>
                        </FormControl>

                        <FormControl fullWidth>
                            <InputLabel id='branding-dashboard-theme-label'>
                                {globalize.translate('LabelDashboardTheme')}
                            </InputLabel>
                            <Select
                                labelId='branding-dashboard-theme-label'
                                value={dashboardTheme}
                                onChange={onDashboardThemeChange}
                            >
                                {themes.map(({ id, name }) => (
                                    <MenuItem key={id} value={id}>
                                        {name}
                                    </MenuItem>
                                ))}
                            </Select>
                        </FormControl>
                    </Stack>
                </Stack>
            </CardContent>
        </Card>
    );
}
