<script lang="ts">
  import { onMount } from 'svelte';
  import { page } from '$app/stores';
  import Sidebar from '$components/layout/Sidebar.svelte';
  import Header from '$components/layout/Header.svelte';
  import { clusterStore } from '$stores/cluster';
  import { authStore } from '$stores/auth';
  import { goto } from '$app/navigation';
  import type { ClusterStatus } from '$api/types';

  let sidebarOpen = false;
  let initialized = false;

  onMount(async () => {
    // Check authentication
    await authStore.initialize();
    
    if (!authStore.isAuthenticated) {
      goto('/login');
      return;
    }

    // Initialize cluster connection
    await clusterStore.connect();
    initialized = true;
  });

  $: currentRoute = $page.url.pathname;
</script>

<div class="min-h-screen bg-surface-50 flex">
  {#if initialized}
    <Sidebar bind:open={sidebarOpen} />
    
    <div class="flex-1 flex flex-col min-w-0">
      <Header bind:sidebarOpen={sidebarOpen} />
      
      <main class="flex-1 p-6 overflow-auto">
        <slot />
      </main>
    </div>
  {:else}
    <div class="flex-1 flex items-center justify-center">
      <div class="animate-spin rounded-full h-12 w-12 border-4 border-primary-500 border-t-transparent"></div>
    </div>
  {/if}
</div>