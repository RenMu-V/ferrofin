import Alert from '@mui/material/Alert';
import Box from '@mui/material/Box';
import Button from '@mui/material/Button';
import Card from '@mui/material/Card';
import CardContent from '@mui/material/CardContent';
import Chip from '@mui/material/Chip';
import FormControlLabel from '@mui/material/FormControlLabel';
import Stack from '@mui/material/Stack';
import Switch from '@mui/material/Switch';
import Typography from '@mui/material/Typography';
import React, { useCallback, useEffect, useState } from 'react';
import { Link } from 'react-router-dom';

import globalize from 'lib/globalize';
import { ServerConnections } from 'lib/jellyfin-apiclient';

interface WebAccessResponse {
    AllowWebLogin: boolean;
}

interface ClientAccessResponse extends WebAccessResponse {
    Mode: 'disabled' | 'blacklist' | 'whitelist';
}

const CLIENT_ACCESS_MODE_KEYS: Record<ClientAccessResponse['Mode'], string> = {
    disabled: 'FerrofinWebAccessModeDisabled',
    blacklist: 'FerrofinWebAccessModeBlacklist',
    whitelist: 'FerrofinWebAccessModeWhitelist'
};

export default function WebAccessCard() {
    const [ allowWebLogin, setAllowWebLogin ] = useState<boolean | null>(null);
    const [ saving, setSaving ] = useState(false);
    const [ error, setError ] = useState<string | null>(null);
    const [ mode, setMode ] = useState<ClientAccessResponse['Mode'] | null>(null);

    useEffect(() => {
        let cancelled = false;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) {
            return;
        }
        apiClient.getJSON(apiClient.getUrl('Ferrofin/ClientAccess'))
            .then((data: ClientAccessResponse) => {
                if (!cancelled) {
                    setMode(data.Mode);
                    setAllowWebLogin(Boolean(data.AllowWebLogin));
                }
            })
            .catch(() => apiClient.getJSON(apiClient.getUrl('Ferrofin/WebAccess'))
                .then((data: WebAccessResponse) => {
                    if (!cancelled) {
                        setAllowWebLogin(Boolean(data.AllowWebLogin));
                    }
                }))
            .catch(() => {
                if (!cancelled) {
                    setError(globalize.translate('FerrofinWebAccessLoadError'));
                }
            });
        return () => {
            cancelled = true;
        };
    }, []);

    const onToggle = useCallback(async (event: React.ChangeEvent<HTMLInputElement>) => {
        const next = event.target.checked;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) {
            return;
        }
        setSaving(true);
        setError(null);
        try {
            const data = await apiClient.ajax({
                type: 'POST',
                url: apiClient.getUrl('Ferrofin/WebAccess'),
                data: JSON.stringify({ AllowWebLogin: next }),
                contentType: 'application/json',
                dataType: 'json'
            }) as WebAccessResponse;
            setAllowWebLogin(Boolean(data.AllowWebLogin));
        } catch {
            setError(globalize.translate('FerrofinWebAccessSaveError'));
        } finally {
            setSaving(false);
        }
    }, []);

    return (
        <Card variant='outlined'>
            <CardContent>
                <Stack spacing={1.5}>
                    <Stack
                        direction='row'
                        alignItems='center'
                        justifyContent='space-between'
                        spacing={1}
                        flexWrap='wrap'
                    >
                        <Typography variant='h2'>
                            {globalize.translate('FerrofinWebAccessTitle')}
                        </Typography>
                        {allowWebLogin !== null && (
                            <Chip
                                size='small'
                                color={allowWebLogin ? 'primary' : 'secondary'}
                                label={
                                    allowWebLogin
                                        ? globalize.translate('FerrofinWebAccessWebAllowed')
                                        : globalize.translate('FerrofinWebAccessWebDenied')
                                }
                            />
                        )}
                    </Stack>

                    {mode !== null ? (
                        <Stack direction='row' spacing={1} alignItems='center' flexWrap='wrap'>
                            <Chip size='small' label={globalize.translate(CLIENT_ACCESS_MODE_KEYS[mode])} />
                            <Button component={Link} to='/configurationpage?name=FerrofinPlaybackStats&tab=clients'>
                                {globalize.translate('FerrofinWebAccessManageRules')}
                            </Button>
                        </Stack>
                    ) : allowWebLogin !== null && (
                        <>
                            <FormControlLabel
                                control={<Switch checked={allowWebLogin} disabled={saving} onChange={onToggle} />}
                                label={globalize.translate('FerrofinWebAccessToggleLabel')}
                            />
                            <Box>
                                <Typography variant='body2' color='text.secondary'>
                                    {globalize.translate('FerrofinWebAccessToggleDesc')}
                                </Typography>
                            </Box>
                        </>
                    )}

                    {error && (
                        <Alert severity='error'>{error}</Alert>
                    )}
                </Stack>
            </CardContent>
        </Card>
    );
}
