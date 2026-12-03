import { router, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { LogOutIcon } from 'lucide-react';
import AppLogo from '@/components/app-logo';
import Button from '@/components/form/button';
import SocialButtons from '@/components/social-buttons';
import { H2 } from '@/components/typograpfy/typography';

type SharedProps = {
    auth: { user: { name: string } };
};

/**
 * Temporary: the signed-in user's home until the projects arrive.
 */
export default function Home() {
    const { t } = useLaravelReactI18n();
    const { auth } = usePage<SharedProps>().props;

    return (
        <div className="flex h-screen w-full flex-col p-4">
            <main className="flex flex-1 flex-col items-center justify-center gap-4">
                <AppLogo icon />
                <H2>{auth.user.name}</H2>
                <Button variant="outline" icon={LogOutIcon} onClick={() => router.post('/logout')}>
                    {t('login.logout')}
                </Button>
            </main>
            <footer className="pt-4">
                <SocialButtons />
            </footer>
        </div>
    );
}
