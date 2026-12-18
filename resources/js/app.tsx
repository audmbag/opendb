import '../css/app.css';
import { createInertiaApp, router } from '@inertiajs/react';
import { LaravelReactI18nProvider } from 'laravel-react-i18n';
import { TooltipProvider } from '@/components/ui/tooltip';
import { initializeTheme } from '@/hooks/use-apparence';
import { initializeColorTheme } from '@/hooks/use-color-theme';
import { getLocale, initializeLocale } from '@/hooks/use-locale';
import { initializeSyntaxTheme } from '@/hooks/use-syntax-theme';
import AppLayout from '@/layouts/app';
import BlankLayout from '@/layouts/blank-layout';
import ChatLayout from '@/layouts/chat-layout';
import { matchWindowBarToPage } from '@/lib/desktop';
import { initializeForbiddenRequestToasts } from '@/lib/http-errors';
import { TranslatorBridge } from '@/lib/i18n';

/**
 * Both languages are in the bundle, from the translation files of lang/: changing the language is immediate.
 */
const translations = import.meta.glob('/lang/*.json', { eager: true });

initializeLocale();

void createInertiaApp({
    serverHead: true,
    layout: (name) => {
        if (['home'].includes(name)) {
            return BlankLayout;
        }

        // The chat keeps its list of the conversations from one conversation to the other.
        if (name.startsWith('projects/conversation/')) {
            return [AppLayout, ChatLayout];
        }

        if (name.startsWith('projects/')) {
            return AppLayout;
        }

        return null;
    },
    strictMode: true,
    withApp(app) {
        return (
            <LaravelReactI18nProvider locale={getLocale()} fallbackLocale="en" files={translations}>
                <TranslatorBridge />
                <TooltipProvider delayDuration={0}>{app}</TooltipProvider>
            </LaravelReactI18nProvider>
        );
    },
    progress: {
        color: '#4B5563',
    },
});

initializeTheme();
initializeColorTheme();
initializeSyntaxTheme();
initializeForbiddenRequestToasts();
matchWindowBarToPage();

if (import.meta.env.DEV && typeof document !== 'undefined') {
    document.addEventListener('laravel:restarted', (event) => {
        event.preventDefault();
        router.reload();
    });
}
