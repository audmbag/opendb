import inertia from '@inertiajs/vite';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import laravel from 'laravel-vite-plugin';
import { defineConfig, lazyPlugins } from 'vite-plus';

export default defineConfig({
    lint: {
        ignorePatterns: [
            'public/**',
            'bootstrap/ssr/**',
            'storage/**',
            'target/**',
            'resources/js/components/ui/**',
            'resources/js/components/reui/**',
            'resources/js/components/ai-elements/**',
            // A helper of the diceui registry, kept as it comes.
            'resources/js/components/visually-hidden-input.tsx',
            // The helpers of the dot matrix animations of the registry, kept as they come.
            'resources/js/lib/dotmatrix-*',
        ],
        options: { denyWarnings: true, typeAware: true, typeCheck: true },
    },
    fmt: {
        printWidth: 120,
        tabWidth: 4,
        singleQuote: true,
        ignorePatterns: [
            '**/*.md',
            'resources/views/**',
            'lang/**',
            'resources/js/components/ui/**',
            'resources/js/components/reui/**',
            'resources/js/components/ai-elements/**',
            'resources/js/lib/dotmatrix-*',
            'resources/js/components/dotmatrix-loader.css',
        ],
    },
    plugins: lazyPlugins(() => [
        laravel({
            input: 'resources/js/app.tsx',
            refresh: ['resources/views/**'],
            // The Rust server uses HTTP by default.
            detectTls: false,
        }),
        inertia(),
        react(),
        tailwindcss(),
    ]),
    server: {
        host: 'localhost',
        // The app writes to storage/ and Cargo to target/: neither is a change to the frontend.
        watch: { ignored: ['**/storage/**', '**/target/**'] },
    },
});
