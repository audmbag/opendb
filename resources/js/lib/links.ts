import type { Locale } from '@/hooks/use-locale';

/**
 * The pages of opendb outside of the application, opened in the browser. The documentation is written in each
 * language of the interface.
 */
export const documentationUrl = (locale: Locale): string => `https://opendb.tools/${locale}/docs`;

export const REPOSITORY_URL = 'https://github.com/audmbag/opendb';
