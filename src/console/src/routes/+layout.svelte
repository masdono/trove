<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/stores';
  import { authStore, isAuthenticated } from '$stores/auth';
  import { clusterStore } from '$stores/cluster';

  // Check auth on each navigation
  $: if ($page.url.pathname !== '/login' && !$isAuthenticated) {
    goto('/login');
  }
</script>

<slot />