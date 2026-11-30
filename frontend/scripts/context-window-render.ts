import { createApp, h, ref } from 'vue';

import 'element-plus/dist/index.css';
import '@/vendor/fontawesome/css/fontawesome.min.css';
import '@/vendor/fontawesome/css/solid.min.css';
import '@/styles/base.css';

import ContextWindowCard from '@/components/chat/ContextWindowCard.vue';
import { installElementPlus } from '@/plugins/elementPlus';

const params = new URLSearchParams(window.location.search);
const sessionId = params.get('session') || 'fixture-display';
const compacted = params.get('compacted') === '1';
const observed = params.get('observed') !== '0';

const app = createApp({
  setup() {
    const open = ref(true);
    return () =>
      h('div', { class: 'messenger-view', style: 'min-height:100vh' }, [
        h(ContextWindowCard, {
          open: open.value,
          sessionId,
          compacted,
          observed,
          'onUpdate:open': (value: boolean) => {
            open.value = value;
          }
        })
      ]);
  }
});

installElementPlus(app);
app.mount('#app');
