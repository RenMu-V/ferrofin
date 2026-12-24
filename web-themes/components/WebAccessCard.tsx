import Alert from '@mui/material/Alert';
import Box from '@mui/material/Box';
import Card from '@mui/material/Card';
import CardContent from '@mui/material/CardContent';
import Chip from '@mui/material/Chip';
import FormControlLabel from '@mui/material/FormControlLabel';
import Stack from '@mui/material/Stack';
import Switch from '@mui/material/Switch';
import Typography from '@mui/material/Typography';
import React, { useCallback, useEffect, useState } from 'react';

import { ServerConnections } from 'lib/jellyfin-apiclient';

interface WebAccessResponse {
    AllowWebLogin: boolean;
}

export default function WebAccessCard() {
    const [ allowWebLogin, setAllowWebLogin ] = useState<boolean | null>(null);
    const [ saving, setSaving ] = useState(false);
    const [ error, setError ] = useState<string | null>(null);

    useEffect(() => {
        let cancelled = false;
        const apiClient = ServerConnections.currentApiClient();
        if (!apiClient) {
            return;
        }
        apiClient
            .getJSON(apiClient.getUrl('Ferrofin/WebAccess'))
            .then((data: WebAccessResponse) => {
                if (!cancelled) {
                    setAllowWebLogin(Boolean(data.AllowWebLogin));
                }
            })
            .catch(() => {
                if (!cancelled) {
                    setError('无法读取网页端登录控制状态');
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
            setError('保存网页端登录控制开关失败，请重试');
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
                            网页端登录控制
                        </Typography>
                        {allowWebLogin !== null && (
                            <Chip
                                size='small'
                                color={allowWebLogin ? 'primary' : 'secondary'}
                                label={allowWebLogin ? '允许网页端登录' : '仅允许客户端登录'}
                            />
                        )}
                    </Stack>

                    <FormControlLabel
                        control={
                            <Switch
                                checked={allowWebLogin ?? true}
                                disabled={allowWebLogin === null || saving}
                                onChange={onToggle}
                            />
                        }
                        label='允许普通用户登录网页端'
                    />

                    <Box>
                        <Typography variant='body2' color='text.secondary'>
                            {allowWebLogin === false
                                ? '已关闭：禁止普通用户登录与访问网页端，仅允许使用客户端（如 Yamby、Infuse、VidHub、SenPlayer 等）登录观看；管理员仍可正常登录网页控制台。'
                                : '已开启：普通用户可通过网页端和客户端登录；关闭后将仅允许客户端（如 Yamby、Infuse、VidHub、SenPlayer 等）登录，并立即生效（无需重启）。'}
                        </Typography>
                    </Box>

                    {error && (
                        <Alert severity='error'>{error}</Alert>
                    )}
                </Stack>
            </CardContent>
        </Card>
    );
}
