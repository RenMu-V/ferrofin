import { buildCustomColorScheme } from 'themes/utils';

/**
 * The "Cyan Rose" (青灰粉 · 浅白) light color scheme:
 * porcelain off-white canvas, cool slate gray typography & structure,
 * mineral cyan primary actions, and soft rose-pink accents.
 */
const theme = buildCustomColorScheme({
    palette: {
        mode: 'light',
        primary: {
            main: '#1496a8',
            dark: '#0e7888',
            light: '#36b5c6',
            contrastText: '#ffffff'
        },
        secondary: {
            main: '#e06b92',
            dark: '#c44f77',
            light: '#f29ab7',
            contrastText: '#ffffff'
        },
        error: {
            main: '#d6456b',
            dark: '#b53154',
            light: '#ea7594',
            contrastText: '#ffffff'
        },
        warning: {
            main: '#d4882a',
            contrastText: '#ffffff'
        },
        info: {
            main: '#1496a8',
            contrastText: '#ffffff'
        },
        success: {
            main: '#1e9e7a',
            contrastText: '#ffffff'
        },
        starIcon: {
            main: '#e06b92'
        },
        background: {
            default: '#f6f8f9',
            paper: '#ffffff'
        },
        text: {
            primary: '#1f2933',
            secondary: '#5b6875'
        },
        divider: 'rgba(31, 41, 51, 0.1)',
        action: {
            hover: 'rgba(20, 150, 168, 0.08)',
            focus: 'rgba(20, 150, 168, 0.16)',
            selected: 'rgba(20, 150, 168, 0.12)',
            selectedOpacity: 0.14
        },
        Alert: {
            infoFilledBg: '#e6f5f8',
            infoFilledColor: '#124c56'
        },
        AppBar: {
            defaultBg: '#ffffff'
        },
        Button: {
            inheritContainedBg: '#e9eef2',
            inheritContainedHoverBg: '#dce4ea'
        },
        FilledInput: {
            bg: '#ffffff'
        },
        SnackbarContent: {
            bg: '#26323d',
            color: '#f6f8f9'
        }
    }
});

export default theme;
