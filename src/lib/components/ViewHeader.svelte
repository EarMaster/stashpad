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
     the window by. -->
<script lang="ts">
  import { tooltip } from "$lib/actions/tooltip";
  import {
    buttonsOverHeader,
    systemWindowButtons,
  } from "$lib/stores/window-frame.svelte";

  let {
    title,
    backLabel,
    onBack,
  }: {
    title: string;
    backLabel: string;
    onBack: () => void;
  } = $props();

  // The same height as the main header where the system's window buttons are placed for it.
  let size = $derived.by(() => {
    if (!systemWindowButtons) return "p-4";
    return buttonsOverHeader() ? "h-[52px] pl-[88px] pr-4" : "h-[52px] px-4";
  });
</script>

<div
  data-tauri-drag-region
  class="flex items-center gap-3 border-b border-border bg-muted/20 shrink-0 {size}"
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
