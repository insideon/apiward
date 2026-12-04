import { vitePreprocess } from "@sveltejs/vite-plugin-svelte";

export default {
  preprocess: vitePreprocess(),
  // The CSP allows no inline styles, so component CSS goes to external files.
  compilerOptions: { css: "external" },
};
