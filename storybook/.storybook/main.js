import { fileURLToPath } from 'node:url';

export default {
  framework: '@storybook/html-vite',
  stories: ['../*.stories.js'],
  viteFinal(config) {
    // Share only the two embedded UI templates with the preview.
    config.server ??= {};
    config.server.fs = {
      ...config.server.fs,
      allow: ['..', '../../src/studio.html', '../../src/overview.html'].map(path =>
        fileURLToPath(new URL(path, import.meta.url)))
    };
    return config;
  }
};
