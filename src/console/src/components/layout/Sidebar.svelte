<script lang="ts">
  import { createEventDispatcher } from 'svelte';
  import {
    LayoutDashboard,
    Server,
    Database,
    Settings,
    Users,
    Activity,
    HardDrive,
    Terminal,
    Key,
    Bell,
    Menu,
    X,
    ChevronRight,
  } from 'lucide-svelte';
  import { clusterStore } from '$stores/cluster';
  import { authStore } from '$stores/auth';
  import { goto } from '$app/navigation';

  export let open = false;

  const dispatch = createEventDispatcher<{
    toggle: boolean;
  }>();

  const navigation = [
    { name: 'Overview', href: '/', icon: LayoutDashboard, roles: ['viewer', 'operator', 'admin', 'identity_admin', 'auditor'] },
    { name: 'Cluster', href: '/cluster', icon: Server, roles: ['viewer', 'operator', 'admin'] },
    { name: 'Nodes', href: '/nodes', icon: Server, roles: ['viewer', 'operator', 'admin'] },
    { name: 'Keys', href: '/keys', icon: Key, roles: ['operator', 'admin', 'auditor'] },
    { name: 'Operations', href: '/operations', icon: Activity, roles: ['operator', 'admin'] },
    { name: 'Monitoring', href: '/monitoring', icon: Activity, roles: ['viewer', 'operator', 'admin', 'auditor'] },
    { name: 'Configuration', href: '/config', icon: Settings, roles: ['admin'] },
    { name: 'Users & Access', href: '/users', icon: Users, roles: ['identity_admin'] },
    { name: 'Audit', href: '/audit', icon: Activity, roles: ['auditor', 'admin'] },
  ];

  function getUserRole(): string {
    const user = $authStore.user;
    if (!user) return 'viewer';
    // Return highest role
    const roleHierarchy = ['viewer', 'operator', 'admin', 'identity_admin', 'auditor'];
    return user.roles.reduce((highest, role) => 
      roleHierarchy.indexOf(role) > roleHierarchy.indexOf(highest) ? role : highest
    , 'viewer');
  }

  function isAuthorized(allowedRoles: string[]): boolean {
    const userRole = getUserRole();
    return allowedRoles.some(role => {
      const userIndex = ['viewer', 'operator', 'admin', 'identity_admin', 'auditor'].indexOf(userRole);
      const roleIndex = ['viewer', 'operator', 'admin', 'identity_admin', 'auditor'].indexOf(role);
      return userIndex >= roleIndex;
    });
  }

  async function handleLogout() {
    await authStore.logout();
    goto('/login');
  }
</script>

<div 
  class="fixed inset-y-0 left-0 z-50 w-64 bg-white border-r border-surface-200 transform transition-transform duration-200 ease-in-out lg:translate-x-0"
  class:open={open}
  class:-translate-x-full={!open}
>
  <!-- Sidebar Header -->
  <div class="flex items-center justify-between h-16 px-4 border-b border-surface-200">
    <div class="flex items-center gap-2">
      <div class="w-8 h-8 bg-primary-600 rounded-lg flex items-center justify-center">
        <Database class="w-5 h-5 text-white" />
      </div>
      <span class="font-semibold text-surface-900">Redis-Svelte</span>
    </div>
    <button
      class="lg:hidden p-2 rounded-lg text-surface-500 hover:bg-surface-100 hover:text-surface-700"
      on:click={() => dispatch('toggle', false)}
      aria-label="Close sidebar"
    >
      <X class="w-5 h-5" />
    </button>
  </div>

  <!-- Navigation -->
  <nav class="flex-1 overflow-y-auto p-4 space-y-1" role="navigation" aria-label="Main navigation">
    {#each navigation as item}
      {#if isAuthorized(item.roles)}
        <a
          href={item.href}
          class:active={$page.url.pathname === item.href || ($page.url.pathname.startsWith(item.href) && item.href !== '/')}
          class="sidebar-link"
          use:router
        >
          <item.icon class="w-5 h-5 flex-shrink-0" />
          <span>{item.name}</span>
        </a>
      {/if}
    {/each}
  </nav>

  <!-- User Info & Logout -->
  <div class="p-4 border-t border-surface-200">
    <div class="flex items-center gap-3 mb-3">
      <div class="w-8 h-8 bg-primary-100 rounded-full flex items-center justify-center">
        <span class="text-sm font-medium text-primary-700">
          {$authStore.user?.name?.charAt(0).toUpperCase() || 'U'}
        </span>
      </div>
      <div class="flex-1 min-w-0">
        <p class="text-sm font-medium text-surface-900 truncate">
          {$authStore.user?.name || 'User'}
        </p>
        <p class="text-xs text-surface-500 truncate">
          {$authStore.user?.email || 'user@example.com'}
        </p>
      </div>
    </div>
    <button
      class="w-full sidebar-link text-red-600 hover:bg-red-50"
      on:click={handleLogout}
    >
      <Terminal class="w-5 h-5" />
      <span>Sign Out</span>
    </button>
  </div>
</div>

<!-- Backdrop for mobile -->
{#if open}
  <div
    class="fixed inset-0 z-40 bg-black/50 lg:hidden"
    on:click={() => dispatch('toggle', false)}
    aria-hidden="true"
  />
{/if}