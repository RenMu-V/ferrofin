import React, { FunctionComponent } from 'react';
import { TaskProps } from '../types/taskProps';
import Box from '@mui/material/Box';
import LinearProgress from '@mui/material/LinearProgress';
import Typography from '@mui/material/Typography';

const formatPercent = (value: number): string => {
    const clamped = Math.min(100, Math.max(0, value));
    return clamped >= 100 ? '100%' : `${clamped.toFixed(1)}%`;
};

const TaskProgress: FunctionComponent<TaskProps> = ({ task }: TaskProps) => {
    const progress = task.CurrentProgressPercentage;
    const hasProgress = typeof progress === 'number' && Number.isFinite(progress);
    const clamped = hasProgress ? Math.min(100, Math.max(0, progress)) : 0;

    return (
        <Box
            sx={{
                display: 'flex',
                alignItems: 'center',
                gap: 1.25,
                height: '1.2rem',
                mr: 2,
                minWidth: '215px'
            }}
        >
            <Box sx={{ flex: 1, minWidth: '140px' }}>
                {hasProgress ? (
                    <LinearProgress
                        variant='determinate'
                        value={clamped}
                        sx={{ height: 6, borderRadius: 999 }}
                    />
                ) : (
                    <LinearProgress sx={{ height: 6, borderRadius: 999 }} />
                )}
            </Box>
            <Box sx={{ flexShrink: 0, minWidth: '3.4rem', textAlign: 'right' }}>
                <Typography
                    variant='body2'
                    color={hasProgress ? 'text.primary' : 'text.secondary'}
                    sx={{
                        fontWeight: 600,
                        fontVariantNumeric: 'tabular-nums',
                        whiteSpace: 'nowrap'
                    }}
                >
                    {formatPercent(clamped)}
                </Typography>
            </Box>
        </Box>
    );
};

export default TaskProgress;
