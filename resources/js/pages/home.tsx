import { router, usePage } from '@inertiajs/react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { LogOutIcon } from 'lucide-react';
import Button from '@/components/form/button';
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
        <div className="flex flex-col items-center gap-4">
            <H2>{auth.user.name}</H2>
            <Button variant="outline" icon={LogOutIcon} onClick={() => router.post('/logout')}>
                {t('login.logout')}
            </Button>
        </div>
    );
}
