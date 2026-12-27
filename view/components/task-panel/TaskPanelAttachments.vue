<template>
  <div
    v-if="
      showAttachmentsPreference &&
      (canAttachFiles ||
        canStageFiles ||
        attachments.length ||
        attachmentsUploading ||
        (showLinksInAttachmentsPreference && (linkReferences.length || addingLinkReferences)))
    "
    class="task-panel__attachments"
  >
    <div class="task-panel__attachments-header">
      <span>Attachments</span>
      <span v-if="attachmentsUploading" class="muted">Uploading…</span>
      <template v-else-if="canAttachFiles || canStageFiles">
        <input
          ref="attachmentPicker"
          type="file"
          multiple
          hidden
          data-testid="attachment-picker"
          @change="onAttachmentPicked"
        />
        <UiButton
          variant="ghost"
          type="button"
          class="task-panel__attach-button"
          title="Attach files (or drop them here, or paste a screenshot)"
          @click="attachmentPicker?.click()"
        >
          <IconGlyph name="paperclip" />
          Attach
        </UiButton>
      </template>
    </div>
    <ul v-if="uploadProgress.length" class="task-panel__upload-progress" aria-label="Upload progress">
      <li
        v-for="item in uploadProgress"
        :key="item.key"
        class="task-panel__upload-row"
        :class="`task-panel__upload-row--${item.state}`"
      >
        <span class="task-panel__upload-name">{{ item.name }}</span>
        <progress
          class="task-panel__upload-bar"
          max="1"
          :value="item.fraction"
          :aria-label="`Uploading ${item.name}`"
        ></progress>
        <span class="task-panel__upload-state">{{ uploadStateLabel(item) }}</span>
      </li>
    </ul>
    <button
      v-if="
        (canAttachFiles && !visibleAttachments.length && !attachmentsUploading) ||
        (canStageFiles && !stagedFiles.length && !stagedLinks.length)
      "
      type="button"
      class="task-panel__attachments-empty"
      @click="attachmentPicker?.click()"
    >
      Drop files here, paste a screenshot, or <span class="task-panel__attachments-browse">browse</span>
    </button>
    <template v-if="canStageFiles && (stagedFiles.length || stagedLinks.length)">
      <ul class="task-panel__attachments-list" data-testid="staged-attachments">
        <li v-for="entry in stagedFiles" :key="entry.key" class="task-panel__attachment">
          <div class="task-panel__attachment-chip">
            <span class="task-panel__attachment-link" :title="entry.file.name">
              <img v-if="entry.previewUrl" class="task-panel__staged-thumb" :src="entry.previewUrl" alt="" />
              <IconGlyph v-else name="paperclip" />
              <span class="task-panel__attachment-name">{{ entry.file.name }}</span>
            </span>
            <UiButton
              variant="ghost"
              icon-only
              type="button"
              class="task-panel__attachment-remove"
              :aria-label="`Remove ${entry.file.name}`"
              :title="`Remove ${entry.file.name}`"
              @click.prevent.stop="unstageFile(entry.key)"
            >
              <IconGlyph name="close" />
            </UiButton>
          </div>
        </li>
        <li v-for="url in stagedLinks" :key="url" class="task-panel__attachment">
          <div class="task-panel__attachment-chip">
            <span class="task-panel__attachment-link" :title="url">
              <IconGlyph name="chevron-right" />
              <span class="task-panel__attachment-name">{{ linkDisplayName(url) }}</span>
            </span>
            <UiButton
              variant="ghost"
              icon-only
              type="button"
              class="task-panel__attachment-remove"
              :aria-label="`Remove ${url}`"
              :title="`Remove ${url}`"
              @click.prevent.stop="unstageLink(url)"
            >
              <IconGlyph name="close" />
            </UiButton>
          </div>
        </li>
      </ul>
      <p class="muted task-panel__staged-note">Attached when you create the task.</p>
    </template>

    <ul v-if="galleryAttachments.length" class="task-panel__gallery">
      <li
        v-for="entry in galleryAttachments"
        :key="entry.attachment || ''"
        class="task-panel__gallery-item"
        :class="{ 'task-panel__gallery-item--drop': dropTarget === entry.attachment }"
        :draggable="canAttachFiles"
        @dragstart="onReorderDragStart($event, 'gallery', entry.attachment || '')"
        @dragover="onReorderDragOver($event, 'gallery', entry.attachment || '')"
        @dragleave="onReorderDragLeave(entry.attachment || '')"
        @drop="onReorderDrop($event, 'gallery', entry.attachment || '')"
        @dragend="onReorderDragEnd"
      >
        <a
          class="task-panel__attachment-link task-panel__gallery-link"
          :href="attachmentUrl(entry.attachment || '')"
          target="_blank"
          rel="noopener"
          :title="attachmentTooltip(entry.attachment || '')"
          @click="openViewer($event, entry.attachment || '')"
          @keydown="onReorderKey($event, 'gallery', entry.attachment || '')"
        >
          <span class="task-panel__gallery-preview">
            <AttachmentTile
              class="task-panel__gallery-image"
              :attachment="attachmentView(entry.attachment || '')"
              :alt="attachmentDisplayName(entry.attachment || '')"
              :title="attachmentTooltip(entry.attachment || '')"
              :preview-width="240"
              cover
            />
          </span>
          <span class="task-panel__attachment-name task-panel__gallery-name">{{
            attachmentDisplayName(entry.attachment || '')
          }}</span>
        </a>
        <span v-if="coverPath === entry.attachment" class="task-panel__cover-badge">Cover</span>
        <span class="task-panel__gallery-actions">
          <UiButton
            v-if="canAttachFiles && coverPath !== entry.attachment && isImagePath(entry.attachment || '')"
            variant="ghost"
            icon-only
            type="button"
            class="task-panel__gallery-action"
            :aria-label="`Use ${attachmentDisplayName(entry.attachment || '')} as cover`"
            :title="`Use ${attachmentDisplayName(entry.attachment || '')} as card cover`"
            @click.prevent.stop="useAsCover(entry.attachment || '')"
          >
            <IconGlyph name="star" />
          </UiButton>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            class="task-panel__attachment-remove task-panel__gallery-action"
            :aria-label="`Remove attachment ${attachmentDisplayName(entry.attachment || '')}`"
            :title="`Remove attachment ${attachmentDisplayName(entry.attachment || '')}`"
            :disabled="attachmentsUploading || removingAttachmentPath === (entry.attachment || '')"
            @click.prevent.stop="deferredRemoval.remove(entry.attachment || '')"
          >
            <IconGlyph name="close" />
          </UiButton>
        </span>
      </li>
    </ul>

    <ul v-if="fileAttachments.length" class="task-panel__attachments-list">
      <li
        v-for="entry in fileAttachments"
        :key="entry.attachment || ''"
        class="task-panel__attachment"
        :class="{ 'task-panel__attachment--drop': dropTarget === entry.attachment }"
        :draggable="canAttachFiles"
        @dragstart="onReorderDragStart($event, 'files', entry.attachment || '')"
        @dragover="onReorderDragOver($event, 'files', entry.attachment || '')"
        @dragleave="onReorderDragLeave(entry.attachment || '')"
        @drop="onReorderDrop($event, 'files', entry.attachment || '')"
        @dragend="onReorderDragEnd"
      >
        <div class="task-panel__attachment-chip">
          <a
            class="task-panel__attachment-link"
            :href="attachmentUrl(entry.attachment || '')"
            target="_blank"
            rel="noopener"
            :title="attachmentTooltip(entry.attachment || '')"
            @click="openViewer($event, entry.attachment || '')"
            @keydown="onReorderKey($event, 'files', entry.attachment || '')"
          >
            <AttachmentTile
              :attachment="attachmentView(entry.attachment || '')"
              :size="22"
              :title="attachmentDisplayName(entry.attachment || '')"
            />
            <span class="task-panel__attachment-name">{{ attachmentDisplayName(entry.attachment || '') }}</span>
          </a>
          <UiButton
            variant="ghost"
            icon-only
            type="button"
            class="task-panel__attachment-remove"
            :aria-label="`Remove attachment ${attachmentDisplayName(entry.attachment || '')}`"
            :title="`Remove attachment ${attachmentDisplayName(entry.attachment || '')}`"
            :disabled="attachmentsUploading || removingAttachmentPath === (entry.attachment || '')"
            @click.prevent.stop="deferredRemoval.remove(entry.attachment || '')"
          >
            <IconGlyph name="close" />
          </UiButton>
        </div>
      </li>
    </ul>
    <AttachmentViewer v-model:open-index="viewerIndex" :attachments="viewerAttachments" :info="attachmentInfo" />

    <div v-if="showLinksInAttachmentsPreference && (linkReferences.length || addingLinkReferences)">
      <div class="task-panel__attachments-header">
        <span>Links</span>
        <span v-if="addingLinkReferences" class="muted">Adding…</span>
      </div>

      <ul class="task-panel__attachments-list">
        <li v-for="entry in linkReferences" :key="entry.link || ''" class="task-panel__attachment">
          <div class="task-panel__attachment-chip">
            <component
              :is="linkHref(entry.link || '') ? 'a' : 'span'"
              class="task-panel__attachment-link"
              v-bind="
                linkHref(entry.link || '')
                  ? { href: linkHref(entry.link || ''), target: '_blank', rel: 'noopener' }
                  : {}
              "
              :title="(entry.link || '').trim()"
            >
              <span class="task-panel__attachment-icon" aria-hidden="true">
                <IconGlyph name="chevron-right" />
              </span>
              <span class="task-panel__attachment-name">{{ linkDisplayName(entry.link || '') }}</span>
            </component>
            <UiButton
              variant="ghost"
              icon-only
              type="button"
              class="task-panel__attachment-remove"
              :aria-label="`Remove link ${linkDisplayName(entry.link || '')}`"
              :title="`Remove link ${linkDisplayName(entry.link || '')}`"
              :disabled="attachmentsUploading || addingLinkReferences || removingLinkUrl === (entry.link || '').trim()"
              @click.prevent.stop="removeLinkReference(entry.link || '')"
            >
              <IconGlyph name="close" />
            </UiButton>
          </div>
        </li>
      </ul>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import type { useTaskPanelAttachments } from '../../composables/task-panel/useTaskPanelAttachments'
import { attachmentDisplayName, linkDisplayName, linkHref } from '../../utils/taskAttachments'
import AttachmentTile from '../AttachmentTile.vue'
import AttachmentViewer from '../AttachmentViewer.vue'
import IconGlyph from '../IconGlyph.vue'
import UiButton from '../UiButton.vue'

const props = defineProps<{ state: ReturnType<typeof useTaskPanelAttachments> }>()

const {
  showAttachmentsPreference,
  showLinksInAttachmentsPreference,
  attachments,
  linkReferences,
  attachmentsUploading,
  addingLinkReferences,
  removingAttachmentPath,
  removingLinkUrl,
  uploadProgress,
  removeLinkReference,
  stagedFiles,
  stagedLinks,
  unstageFile,
  unstageLink,
  attachPickedFiles,
  canAttachFiles,
  canStageFiles,
  attachmentUrl,
  attachmentView,
  isImagePath,
  deferredRemoval,
  visibleAttachments,
  galleryAttachments,
  fileAttachments,
  coverPath,
  viewerIndex,
  viewerAttachments,
  openViewer,
  attachmentInfo,
  attachmentTooltip,
  uploadStateLabel,
  dropTarget,
  useAsCover,
  onReorderDragStart,
  onReorderDragOver,
  onReorderDragLeave,
  onReorderDrop,
  onReorderDragEnd,
  onReorderKey,
} = props.state

const attachmentPicker = ref<HTMLInputElement | null>(null)
function onAttachmentPicked(event: Event) {
  const input = event.target as HTMLInputElement
  const files = Array.from(input.files ?? [])
  input.value = ''
  void attachPickedFiles(files)
}
</script>

<style scoped>
.task-panel__attachments {
  margin-top: var(--space-2, 0.5rem);
  display: flex;
  flex-direction: column;
  gap: var(--space-2, 0.5rem);
}

.task-panel__attachments-header {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: var(--space-2, 0.5rem);
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted, var(--muted));
}

.task-panel__attachments-header {
  align-items: center;
  min-height: 28px;
}

.task-panel__attach-button.btn {
  gap: 4px;
  padding: 2px 8px;
  font-size: var(--text-xs, 0.75rem);
}

.task-panel__attachments-empty {
  margin: 0;
  padding: 12px;
  width: 100%;
  border: 1px dashed var(--color-border, var(--border));
  border-radius: var(--radius-md, 0.375rem);
  background: transparent;
  font: inherit;
  font-size: var(--text-xs, 0.75rem);
  color: var(--color-muted, var(--muted));
  text-align: center;
  cursor: pointer;
}

.task-panel__attachments-empty:hover,
.task-panel__attachments-empty:focus-visible {
  border-color: var(--color-accent);
  color: var(--color-fg, inherit);
}

.task-panel__attachments-browse {
  color: var(--color-accent-strong);
  text-decoration: underline;
}

.task-panel__attachments-list {
  list-style: none;
  padding: 0;
  margin: 0;
  display: flex;
  flex-direction: row;
  flex-wrap: wrap;
  gap: var(--space-2, 0.5rem);
}

.task-panel__attachment {
  max-width: 100%;
}

.task-panel__attachment-chip {
  display: flex;
  align-items: center;
  gap: var(--space-1, 0.25rem);
  padding: 2px var(--space-2, 0.5rem);
  border-radius: var(--radius-md, 0.375rem);
  border: 1px solid var(--color-border, var(--border));
  background: color-mix(in oklab, var(--color-surface, var(--bg)) 96%, transparent);
  min-width: 0;
}

.task-panel__attachment-link {
  display: flex;
  align-items: center;
  gap: var(--space-2, 0.5rem);
  text-decoration: none;
  min-width: 0;
  flex: 1;
}

a.task-panel__attachment-link:hover {
  text-decoration: underline;
}

.task-panel__attachment-remove {
  flex: 0 0 auto;
}

.task-panel__attachment-remove.btn.icon-only {
  width: 1.6rem;
  height: 1.6rem;
  min-width: 0;
  min-height: 0;
}

.task-panel__attachment-remove.btn.icon-only .icon-glyph {
  font-size: 1rem;
}

.task-panel__gallery {
  list-style: none;
  padding: 0;
  margin: 0;
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
  gap: var(--space-2, 0.5rem);
}

.task-panel__gallery-item {
  position: relative;
  min-width: 0;
}

.task-panel__gallery-link.task-panel__attachment-link {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 4px;
  border: 1px solid var(--color-border, var(--border));
  border-radius: var(--radius-md, 0.375rem);
  overflow: hidden;
  background: var(--color-surface);
}

.task-panel__gallery-link:hover {
  text-decoration: none;
  border-color: var(--color-accent);
}

.task-panel__gallery-preview {
  display: block;
  height: 120px;
  overflow: hidden;
  border-bottom: 1px solid var(--color-border, var(--border));
}

.task-panel__gallery-name {
  color: var(--color-fg);
  padding: 0 8px 6px;
  font-size: var(--text-xs, 0.75rem);
}

.task-panel__gallery-actions {
  position: absolute;
  top: 4px;
  right: 4px;
  display: flex;
  gap: 4px;
  opacity: 0;
  transition: opacity 0.12s ease;
}

.task-panel__gallery-action.btn.icon-only {
  background: color-mix(in oklab, var(--color-bg) 85%, transparent);
}

.task-panel__gallery-item:hover .task-panel__gallery-actions,
.task-panel__gallery-item:focus-within .task-panel__gallery-actions {
  opacity: 1;
}

@media (hover: none) {
  .task-panel__gallery-actions {
    opacity: 1;
  }
}

.task-panel__cover-badge {
  position: absolute;
  top: 6px;
  left: 6px;
  padding: 1px 6px;
  border-radius: var(--radius-pill);
  font-size: 11px;
  font-weight: 600;
  color: var(--color-fg);
  background: color-mix(in oklab, var(--color-bg) 85%, transparent);
  pointer-events: none;
}

.task-panel__gallery-item[draggable='true'] .task-panel__gallery-link {
  cursor: grab;
}

.task-panel__gallery-item--drop .task-panel__gallery-link,
.task-panel__attachment--drop .task-panel__attachment-chip {
  outline: 2px solid var(--color-accent);
  outline-offset: 2px;
}

.task-panel__upload-progress {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
  font-size: var(--text-xs, 0.75rem);
}

.task-panel__upload-row {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 120px 48px;
  align-items: center;
  gap: 8px;
}

.task-panel__upload-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.task-panel__upload-bar {
  width: 100%;
  height: 6px;
  accent-color: var(--color-accent);
}

.task-panel__upload-state {
  text-align: right;
  color: var(--color-muted, var(--muted));
}

.task-panel__upload-row--failed .task-panel__upload-state {
  color: var(--color-danger-strong);
}

.task-panel__attachment-icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  width: 1em;
  height: 1em;
}

.task-panel__staged-thumb {
  width: 22px;
  height: 22px;
  object-fit: cover;
  border-radius: var(--radius-sm, 4px);
  flex: 0 0 auto;
}

.task-panel__staged-note {
  margin: 4px 0 0;
  font-size: var(--text-xs, 0.75rem);
}

.task-panel__attachment-name {
  font-size: var(--text-sm, 0.875rem);
  font-weight: 500;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
