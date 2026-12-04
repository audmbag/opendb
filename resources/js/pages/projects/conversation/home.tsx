import { Head } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import AppLogo from '@/components/app-logo';
import { H3 } from '@/components/typograpfy/typography';

/**
 * The home page of a project, where its chat starts. The prompt and the list of the conversations come with the
 * agent.
 */
const Home = () => {
    const { t } = useLaravelReactI18n();

    return (
        <div className="flex h-full flex-col items-center gap-8 p-4 pt-[min(8rem,15dvh)]">
            <Head title={t('projects.menu.chat')} />
            <AppLogo />
            <H3 className="font-normal">{t('conversations.welcome')}</H3>
        </div>
    );
};

export default Home;
