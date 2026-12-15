// Local preview of the blocks with made-up data. Not part of the owner page build.
// Run from src/owner/web: ./node_modules/.bin/vite --config src/blocks/demo/vite.demo.config.ts
import {defineConfig} from 'vite';
import react from '@vitejs/plugin-react';
import {fileURLToPath} from 'node:url';
export default defineConfig({root:fileURLToPath(new URL('.',import.meta.url)),plugins:[react()],server:{port:Number(process.env.BLOCKS_PORT??5391),strictPort:true}});
