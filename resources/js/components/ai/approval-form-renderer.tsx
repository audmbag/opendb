import { useHttp } from '@inertiajs/react';
import type { ToolUIPart } from 'ai';
import { useLaravelReactI18n } from 'laravel-react-i18n';
import { FilePlus2Icon, Table2Icon, TriangleAlertIcon } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { useConversationId } from '@/components/ai/artifacts/format';
import CardFrame from '@/components/card-frame';
import Button from '@/components/form/button';
import RecordFormFields, { initialRecordValues } from '@/components/record-form-fields';
import type { RecordValue } from '@/components/record-form-fields';
import { Badge } from '@/components/reui/badge';
import { Skeleton } from '@/components/ui/skeleton';
import { trans, translateErrors } from '@/lib/i18n';
import type { RecordForm, RecordFormField } from '@/types/databases';

type Props = {
    part: ToolUIPart;
    onApprovalResponded?: ({ id, approved }: { id: string; approved: boolean }) => void;
};

type CreateRecordInput = {
    table?: string;
    known_values?: Record<string, unknown>;
};

/**
 * The address of the form of a CreateRecord call, read and submitted there, written by hand while Laravel Rust has no
 * typed routes like Wayfinder.
 */
const recordFormUrl = (conversationId: string, toolCallId: string): string =>
    `/conversations/${conversationId}/tool-calls/${encodeURIComponent(toolCallId)}/record`;

/**
 * The form of the row a CreateRecord call would write, prefilled with the values the agent knows: the user submits it
 * to approve the call, or cancels it to reject the call.
 */
export default function ApprovalFormRenderer({ part, onApprovalResponded }: Props) {
    const { t } = useLaravelReactI18n();
    const conversationId = useConversationId();
    const input = (part.input ?? {}) as CreateRecordInput;
    const table = input.table ?? '';
    const url = recordFormUrl(conversationId, part.toolCallId);

    const [fields, setFields] = useState<RecordFormField[] | null>(null);
    const [loadingError, setLoadingError] = useState<string | null>(null);
    const [submitError, setSubmitError] = useState<string | null>(null);

    const formRequest = useHttp<null, { data: RecordForm }>();
    const submitRequest = useHttp<Record<string, RecordValue>, unknown>({});

    useEffect(() => {
        void formRequest.get(url, {
            onSuccess: ({ data }) => {
                setFields(data.fields);
                submitRequest.setData(initialRecordValues(data.fields, input.known_values ?? {}));
            },
            onHttpException: () => {
                setLoadingError(trans('tables.records.structure_failed', { table }));

                return false;
            },
            onNetworkError: () => {
                setLoadingError(trans('common.server_unreachable'));

                return false;
            },
        });
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [url]);

    // The messages name each field by its column, as the database does.
    const errors = useMemo(
        () =>
            translateErrors(
                submitRequest.errors as Partial<Record<string, string>>,
                Object.fromEntries((fields ?? []).map((field) => [field.name, field.name])),
            ),
        [submitRequest.errors, fields],
    );

    // The database could not check the values, or not be reached.
    const databaseError = errors.query ?? errors.connection;

    const respond = (approved: boolean) => onApprovalResponded?.({ id: part.approval!.id, approved });

    const submit = (event: React.FormEvent) => {
        event.preventDefault();

        setSubmitError(null);

        void submitRequest.post(url, {
            onSuccess: () => respond(true),
            onHttpException: () => {
                setSubmitError(trans('ai.approvals.form_expired'));

                return false;
            },
        });
    };

    return (
        <CardFrame className="rounded-b-none">
            <form onSubmit={submit} className="flex flex-col gap-4">
                <div className="flex items-center gap-2 text-sm font-medium">
                    <FilePlus2Icon className="size-4 text-green-500" />
                    {t('ai.approvals.new_record')}
                    <Badge variant="secondary" size="xl">
                        <Table2Icon className="size-4 text-muted-foreground" />
                        {table}
                    </Badge>
                </div>

                {(loadingError || submitError || databaseError) && (
                    <p className="flex items-center gap-2 text-sm text-destructive">
                        <TriangleAlertIcon className="size-4 shrink-0" />
                        {loadingError ?? submitError ?? databaseError}
                    </p>
                )}

                {!fields && !loadingError && (
                    <div className="grid gap-4 sm:grid-cols-2">
                        {Array.from({ length: 4 }, (_, index) => (
                            <div key={index} className="flex flex-col gap-2">
                                <Skeleton className="h-4 w-24" />
                                <Skeleton className="h-9 w-full" />
                            </div>
                        ))}
                    </div>
                )}

                {fields && (
                    <RecordFormFields
                        fields={fields}
                        values={submitRequest.data}
                        errors={errors}
                        onChange={(field, value) => submitRequest.setData(field, value)}
                    />
                )}

                <div className="flex items-center justify-end gap-2">
                    <Button
                        type="button"
                        variant="outline"
                        onClick={() => respond(false)}
                        disabled={submitRequest.processing}
                    >
                        {t('common.cancel')}
                    </Button>
                    <Button type="submit" processing={submitRequest.processing} disabled={!fields}>
                        {t('common.save')}
                    </Button>
                </div>
            </form>
        </CardFrame>
    );
}
