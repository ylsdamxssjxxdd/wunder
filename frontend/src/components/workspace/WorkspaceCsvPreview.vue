<template>
  <div class="workspace-csv-preview">
    <div v-if="!records.length" class="workspace-files-preview-state">
      {{ t('workspace.preview.emptyContent') }}
    </div>
    <template v-else>
      <div class="workspace-csv-table-scroll">
        <table class="workspace-csv-table">
          <thead>
            <tr>
              <th class="workspace-csv-row-number" scope="col">#</th>
              <th v-for="(header, index) in headers" :key="index" scope="col">
                {{ header || workspaceCsvColumnLabel(index) }}
              </th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="row in visibleRows" :key="row.number">
              <th class="workspace-csv-row-number" scope="row">{{ row.number }}</th>
              <td v-for="(cell, index) in row.cells" :key="index" :title="cell">{{ cell }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <div class="workspace-csv-status">
        <span>{{ t('workspace.preview.csv.summary', { rows: dataRows.length, columns: headers.length }) }}</span>
        <div v-if="pageCount > 1" class="workspace-csv-pagination">
          <button
            type="button"
            :disabled="currentPage <= 1"
            :aria-label="t('workspace.preview.csv.previousPage')"
            :title="t('workspace.preview.csv.previousPage')"
            @click="currentPage -= 1"
          >
            <i class="fa-solid fa-chevron-left" aria-hidden="true"></i>
          </button>
          <span aria-live="polite">{{ currentPage }} / {{ pageCount }}</span>
          <button
            type="button"
            :disabled="currentPage >= pageCount"
            :aria-label="t('workspace.preview.csv.nextPage')"
            :title="t('workspace.preview.csv.nextPage')"
            @click="currentPage += 1"
          >
            <i class="fa-solid fa-chevron-right" aria-hidden="true"></i>
          </button>
        </div>
      </div>
    </template>
  </div>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';

import { useI18n } from '@/i18n';
import { parseWorkspaceCsv, workspaceCsvColumnLabel } from '@/utils/workspaceCsvPreview';

const PAGE_SIZE = 100;

const props = defineProps<{
  content: string;
}>();

const { t } = useI18n();
const currentPage = ref(1);
const records = computed(() => parseWorkspaceCsv(props.content));
const columnCount = computed(() => records.value.reduce((count, row) => Math.max(count, row.length), 0));
const headers = computed(() =>
  Array.from({ length: columnCount.value }, (_, index) => String(records.value[0]?.[index] ?? ''))
);
const dataRows = computed(() => records.value.slice(1));
const pageCount = computed(() => Math.max(1, Math.ceil(dataRows.value.length / PAGE_SIZE)));
const visibleRows = computed(() => {
  const start = (currentPage.value - 1) * PAGE_SIZE;
  return dataRows.value.slice(start, start + PAGE_SIZE).map((row, index) => ({
    number: start + index + 2,
    cells: Array.from({ length: columnCount.value }, (_, columnIndex) => String(row[columnIndex] ?? ''))
  }));
});

watch(
  () => props.content,
  () => {
    currentPage.value = 1;
  }
);

watch(pageCount, (count) => {
  currentPage.value = Math.min(currentPage.value, count);
});
</script>
