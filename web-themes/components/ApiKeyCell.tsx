import Box from '@mui/material/Box';
import Button from '@mui/material/Button';
import IconButton from '@mui/material/IconButton';
import Tooltip from '@mui/material/Tooltip';
import Typography from '@mui/material/Typography';
import CheckIcon from '@mui/icons-material/Check';
import ContentCopyIcon from '@mui/icons-material/ContentCopy';
import VisibilityIcon from '@mui/icons-material/Visibility';
import VisibilityOffIcon from '@mui/icons-material/VisibilityOff';
import React, { useCallback, useEffect, useRef, useState } from 'react';

import globalize from 'lib/globalize';

interface ApiKeyCellProps {
    token: string;
}

function maskToken(raw: string): string {
    const trimmed = raw.trim();
    if (!trimmed) return '—';
    if (trimmed.length <= 8) return '••••••••';
    return `${trimmed.slice(0, 4)}••••••••••••${trimmed.slice(-4)}`;
}

async function copyText(text: string): Promise<boolean> {
    if (navigator.clipboard && window.isSecureContext) {
        try {
            await navigator.clipboard.writeText(text);
            return true;
        } catch {
            /* fall through to textarea copy */
        }
    }
    try {
        const el = document.createElement('textarea');
        el.value = text;
        el.setAttribute('readonly', '');
        el.style.position = 'fixed';
        el.style.opacity = '0';
        document.body.appendChild(el);
        el.select();
        const ok = document.execCommand('copy');
        document.body.removeChild(el);
        return ok;
    } catch {
        return false;
    }
}

export default function ApiKeyCell({ token }: ApiKeyCellProps) {
    const [ revealed, setRevealed ] = useState(false);
    const [ copied, setCopied ] = useState(false);
    const hideTimerRef = useRef<number | null>(null);
    const copyTimerRef = useRef<number | null>(null);

    useEffect(() => {
        return () => {
            if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
            if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
        };
    }, []);

    const onToggleReveal = useCallback(() => {
        if (hideTimerRef.current) {
            window.clearTimeout(hideTimerRef.current);
            hideTimerRef.current = null;
        }
        setRevealed((prev) => {
            const next = !prev;
            if (next) {
                hideTimerRef.current = window.setTimeout(() => {
                    setRevealed(false);
                    hideTimerRef.current = null;
                }, 15_000);
            }
            return next;
        });
    }, []);

    const onCopy = useCallback(async () => {
        if (!token) return;
        const ok = await copyText(token);
        if (!ok) return;
        setCopied(true);
        if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = window.setTimeout(() => {
            setCopied(false);
            copyTimerRef.current = null;
        }, 2000);
    }, [ token ]);

    return (
        <Box sx={{ display: 'flex', alignItems: 'center', gap: 1, flexWrap: 'nowrap' }}>
            <Typography
                variant='body2'
                component='code'
                sx={{
                    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
                    letterSpacing: revealed ? 'normal' : '0.04em',
                    userSelect: revealed ? 'all' : 'none'
                }}
            >
                {revealed ? token : maskToken(token)}
            </Typography>
            {token && (
                <>
                    <Button
                        size='small'
                        variant={copied ? 'contained' : 'outlined'}
                        color={copied ? 'success' : 'primary'}
                        startIcon={copied ? <CheckIcon fontSize='small' /> : <ContentCopyIcon fontSize='small' />}
                        onClick={() => void onCopy()}
                        sx={{ minWidth: 'auto', px: 1.25, py: 0.25, whiteSpace: 'nowrap', flexShrink: 0 }}
                    >
                        {copied ? globalize.translate('FerrofinApiKeyCopied') : globalize.translate('FerrofinApiKeyCopy')}
                    </Button>
                    <Tooltip
                        title={
                            revealed
                                ? globalize.translate('FerrofinApiKeyHide')
                                : globalize.translate('FerrofinApiKeyShowTooltip')
                        }
                    >
                        <IconButton
                            size='small'
                            onClick={onToggleReveal}
                            aria-label={
                                revealed
                                    ? globalize.translate('FerrofinApiKeyHide')
                                    : globalize.translate('FerrofinApiKeyShow')
                            }
                        >
                            {revealed ? <VisibilityOffIcon fontSize='small' /> : <VisibilityIcon fontSize='small' />}
                        </IconButton>
                    </Tooltip>
                </>
            )}
        </Box>
    );
}
