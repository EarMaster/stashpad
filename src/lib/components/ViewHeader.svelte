<!--
// SPDX-License-Identifier: AGPL-3.0-only

// Copyright (C) 2026 Nico Wiedemann
//
// This file is part of Stashpad.
// Stashpad is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License, version 3,
// as published by the Free Software Foundation.
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
// See the GNU Affero General Public License for more details.
-->

<!-- The top of a view opened from the main one: back button and title, and a handle to drag
     the window by. As tall as the main header. -->
<script lang="ts">
  import { tooltip } from "$lib/actions/tooltip";
  import { buttonsOverHeader } from "$lib/stores/window-frame.svelte";

  let {
    title,
    backLabel,
    onBack,
  }: {
    title: string;
    backLabel: string;
    onBack: () => void;
  } = $props();
</script>

<div
  data-tauri-drag-region
  class="flex h-(--header-height) items-center gap-3 pr-4 {buttonsOverHeader()
    ? 'pl-[88px]'
    : 'pl-4'} border-b border-border bg-muted/20 shrink-0"
>
  <button
    class="p-2 hover:bg-muted rounded-md text-muted-foreground hover:text-foreground transition-colors"
    onclick={onBack}
    title={backLabel}
    use:tooltip
  >
    ←
  </button>
  <h1 class="text-xl font-bold tracking-tight">{title}</h1>
</div>
