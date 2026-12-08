import { Link, usePage } from '@inertiajs/react';
import { ExternalLinkIcon, MoreHorizontalIcon } from 'lucide-react';
import type { LucideIcon } from 'lucide-react';
import * as React from 'react';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { Fragment, useCallback } from 'react';
import DropdownMenu from '@/components/dropdown-menu';
import type { DropdownMenuItemType } from '@/components/dropdown-menu';
import Button from '@/components/form/button';
import { Kbd, KbdGroup } from '@/components/ui/kbd';
import { Separator } from '@/components/ui/separator';
import { Editable, EditableArea, EditableInput, EditablePreview } from '@/components/ui/editable';
import { SidebarMenuButton, SidebarMenuItem as UISidebarMenuItem, useSidebar } from '@/components/ui/sidebar';
import { Skeleton } from '@/components/ui/skeleton';
import { cn } from '@/lib/utils';

export type SidebarMenuItemType = {
    label: string;
    icon?: LucideIcon;
    separator?: boolean;
    external?: boolean;
    shortcut?: string[];
    variant?: React.ComponentProps<typeof SidebarMenuButton>['variant'];
    options?: DropdownMenuItemType[];
    hiddenOnSidebarClosed?: boolean;
    onClick?: () => void;
    href?: string;
    isActive?: boolean;
    viewTransition?: boolean;
    /**
     * Shows a placeholder instead of the label while it is not known yet, like the title being generated.
     */
    loading?: boolean;
    /**
     * Shows a field to rename the entry in place of its label.
     */
    editing?: boolean;
    onSubmitEditing?: (value: string) => void;
    onCancelEditing?: () => void;
};

/**
 * The dropdown trigger lives inside the item's link: stop its click from navigating.
 */
const preventLinkNavigation = (event: React.MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
};

/**
 * An entry of a sidebar: a link, a button, or a link with a menu of its own, renamed in place when it is edited.
 */
export const SidebarMenuItem = ({
    label,
    icon: Icon,
    separator,
    external,
    shortcut,
    variant,
    options = [],
    hiddenOnSidebarClosed = false,
    href,
    isActive,
    viewTransition,
    loading = false,
    editing,
    onSubmitEditing,
    onCancelEditing,
    onClick,
    ...props
}: SidebarMenuItemType & React.ComponentProps<typeof Fragment>) => {
    const { t } = useLaravelReactI18n();
    const { open } = useSidebar();
    const { url } = usePage();

    const isCurrentPage = isActive ?? (!!href && !external && url.split('?')[0] === href);

    const handleEditing = useCallback(
        (value: string) => {
            if (value === label) {
                onCancelEditing?.();

                return;
            }

            onSubmitEditing?.(value);
        },
        [label, onCancelEditing, onSubmitEditing],
    );

    const content = (
        <>
            {Icon && <Icon />}
            {loading ? (
                <Skeleton className="h-3.5 w-full max-w-36" />
            ) : (
                <span
                    className={cn('min-w-0 flex-1 overflow-hidden mask-r-from-[calc(100%-1.5rem)] text-clip!', {
                        'group-hover/menu-button:mask-r-from-[calc(100%-3.5rem)] group-has-data-[state=open]/menu-button:mask-r-from-[calc(100%-3.5rem)]':
                            options.length > 0,
                    })}
                >
                    {label}
                </span>
            )}
            {external && <ExternalLinkIcon className="ml-auto" />}
            {shortcut && (
                <KbdGroup className="ml-auto">
                    {shortcut.map((key) => (
                        <Kbd key={key} className="ml-auto">
                            {key}
                        </Kbd>
                    ))}
                </KbdGroup>
            )}
        </>
    );

    return (
        <Fragment {...props}>
            {(!hiddenOnSidebarClosed || open) && (
                <>
                    <UISidebarMenuItem>
                        <SidebarMenuButton
                            asChild
                            // The tooltip would take the first Escape, meant to cancel the renaming.
                            tooltip={editing ? undefined : label}
                            variant={variant}
                            isActive={isCurrentPage}
                            title={hiddenOnSidebarClosed ? label : undefined}
                            className={cn(
                                'text-nowrap data-active:bg-zinc-200 data-active:text-sidebar-foreground data-active:hover:bg-zinc-200 dark:data-active:bg-zinc-800',
                                {
                                    relative: options.length > 0,
                                    'p-0': editing,
                                },
                            )}
                        >
                            {editing ? (
                                <Editable
                                    defaultValue={label}
                                    onSubmit={handleEditing}
                                    onCancel={onCancelEditing}
                                    placeholder={t('conversations.title_placeholder')}
                                    editing={editing}
                                >
                                    <EditableArea>
                                        <EditablePreview />
                                        <EditableInput className="px-1" autoComplete="off" />
                                    </EditableArea>
                                </Editable>
                            ) : onClick && !href ? (
                                <button type="button" onClick={onClick}>
                                    {content}
                                </button>
                            ) : external ? (
                                <a href={href} target="_blank" rel="noreferrer">
                                    {content}
                                </a>
                            ) : (
                                <Link href={href} viewTransition={viewTransition}>
                                    {content}
                                    {options.length > 0 && (
                                        <DropdownMenu items={options}>
                                            <Button
                                                icon={MoreHorizontalIcon}
                                                variant="ghost"
                                                size="icon-sm"
                                                className="absolute top-0.5 right-0.5 size-7 opacity-0 group-focus-within/menu-button:opacity-100 group-hover/menu-button:opacity-100 hover:bg-black/5 data-[state=open]:opacity-100 dark:hover:bg-white/10 [@media(hover:none)]:opacity-100"
                                                onClick={preventLinkNavigation}
                                            />
                                        </DropdownMenu>
                                    )}
                                </Link>
                            )}
                        </SidebarMenuButton>
                    </UISidebarMenuItem>
                    {separator && <Separator />}
                </>
            )}
        </Fragment>
    );
};

export default SidebarMenuItem;
