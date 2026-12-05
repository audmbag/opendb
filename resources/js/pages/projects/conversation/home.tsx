import { Head } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import PromptInput from '@/components/ai/prompt-input';
import AppLogo from '@/components/app-logo';
import { H3 } from '@/components/typograpfy/typography';
import { useConversation } from '@/hooks/use-conversation';

/**
 * The home page of a project, where a conversation with its agent starts.
 */
const Home = () => {
    const { t } = useLaravelReactI18n();
    const { startConversationRequest, startConversation } = useConversation();

    return (
        <div className="flex h-full flex-col items-center gap-8 p-4 pt-[min(8rem,15dvh)]">
            <Head title={t('projects.menu.chat')} />
            <AppLogo />
            <H3 className="font-normal">{t('conversations.welcome')}</H3>
            <PromptInput
                onSubmit={startConversation}
                className="[view-transition-name:prompt-input]"
                loading={startConversationRequest.processing}
            />
        </div>
    );
};

export default Home;
