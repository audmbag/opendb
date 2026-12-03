import { RecentProjects } from '@/components/recent-projects';

export default function Home() {
    return (
        <div className="mx-auto flex w-full flex-col items-center gap-4">
            <div className="w-full max-w-5xl pt-4">
                <RecentProjects />
            </div>
        </div>
    );
}
