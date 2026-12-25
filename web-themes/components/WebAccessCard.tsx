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

import { ServerConnections } from 'lib/jellyfin-apiclient';

interface WebAccessResponse {
    AllowWebLogin: boolean;
}

interface ClientAccessResponse extends WebAccessResponse {
    Mode: 'disabled' | 'blacklist' | 'whitelist';
}

const CLIENT_ACCESS_MODE_LABELS = { disabled: '名单已停用', blacklist: '黑名单模式', whitelist: '白名单模式' };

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
                    setError('无法读取客户端访问设置');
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
                            客户端访问控制
                        </Typography>
                        {allowWebLogin !== null && (
                            <Chip
                                size='small'
                                color={allowWebLogin ? 'primary' : 'secondary'}
                                label={allowWebLogin ? '允许普通用户网页登录' : '禁止普通用户网页登录'}
                            />
                        )}
                    </Stack>

                    {mode !== null ? (
                        <Stack direction='row' spacing={1} alignItems='center' flexWrap='wrap'>
                            <Chip size='small' label={CLIENT_ACCESS_MODE_LABELS[mode]} />
                            <Button component={Link} to='/configurationpage?name=FerrofinPlaybackStats&tab=clients'>
                                管理访问规则
                            </Button>
                        </Stack>
                    ) : allowWebLogin !== null && (
                        <>
                            <FormControlLabel
                                control={<Switch checked={allowWebLogin} disabled={saving} onChange={onToggle} />}
                                label='允许普通用户登录网页端'
                            />
                            <Box>
                                <Typography variant='body2' color='text.secondary'>
                                    关闭后普通用户只能使用客户端登录，管理员仍可登录网页控制台。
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
