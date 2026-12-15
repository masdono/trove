<script lang="ts">
  import { createEventDispatcher } from 'svelte';
  import { Menu, Bell, Search, ChevronDown, Sun, Moon, Globe, Shield } from 'lucide-svelte';
  import { clusterStore } from '$stores/cluster';
  import { authStore } from '$stores/auth';

  export let sidebarOpen = false;

  const dispatch = createEventDispatcher<{
    toggleSidebar: boolean;
  }>();

  let showNotifications = false;
  let showUserMenu = false;
  let showThemeMenu = false;

  const notifications = [
    { id: 1, type: 'warning', message: 'Node 3 replication lag: 2.5s', time: '2 min ago', read: false },
    { id: 2, type: 'info', message: 'Backup completed successfully', time: '15 min ago', read: false },
    { id: 3, type: 'success', message: 'New node joined cluster', time: '1 hour ago', read: true },
  ];

  const unreadCount = notifications.filter(n => !n.read).length;

  function toggleSidebar() {
    sidebarOpen = !sidebarOpen;
    dispatch('toggleSidebar', sidebarOpen);
  }

  function markAllRead() {
    notifications.forEach(n => n.read = true);
  }
</script>

<header class="h-16 bg-white border-b border-surface-200 sticky top-0 z-40">
  <div class="flex items-center justify-between h-full px-4 lg:px-6">
    <!-- Left: Mobile menu button + Search -->
    <div class="flex items-center gap-4">
      <button
        class="lg:hidden p-2 rounded-lg text-surface-500 hover:bg-surface-100 hover:text-surface-700"
        on:click={toggleSidebar}
        aria-label="Toggle sidebar"
      >
        <Menu class="w-6 h-6" />
      </button>

      <div class="hidden md:block relative">
        <Search class="absolute left-3 top-1/2 -translate-y-1/2 w-5 h-5 text-surface-400" />
        <input
          type="search"
          placeholder="Search keys, commands, nodes..."
          class="input pl-10 pr-4 w-80"
        />
      </div>
    </div>

    <!-- Right: Cluster status, notifications, user menu -->
    <div class="flex items-center gap-3">
      <!-- Cluster Status Indicator -->
      <div class="hidden md:flex items-center gap-2 px-3 py-1.5 rounded-lg bg-surface-50 border border-surface-200">
        <span 
          class="w-2 h-2 rounded-full"
          class:status-healthy={$clusterStore.status === 'healthy'}
          class:status-degraded={$clusterStore.status === 'degraded'}
          class:status-critical={$clusterStore.status === 'critical'}
        />
        <span class="text-sm font-medium text-surface-700 capitalize">
          {$clusterStore.status || 'unknown'}
        </span>
      </div>

      <!-- Notifications -->
      <div class="relative">
        <button
          class="p-2 rounded-lg text-surface-500 hover:bg-surface-100 hover:text-surface-700 relative"
          on:click={() => showNotifications = !showNotifications}
          aria-label="Notifications"
          aria-expanded={showNotifications}
        >
          <Bell class="w-5 h-5" />
          {#if unreadCount > 0}
            <span class="absolute -top-1 -right-1 w-4 h-4 bg-red-500 text-white text-xs font-medium rounded-full flex items-center justify-center">
              {unreadCount > 9 ? '9+' : unreadCount}
            </span>
          {/if}
        </button>

        {#if showNotifications}
          <div class="absolute right-0 mt-2 w-80 bg-white rounded-xl border border-surface-200 shadow-lg py-2 animate-in">
            <div class="px-4 py-3 border-b border-surface-200 flex items-center justify-between">
              <h3 class="font-semibold text-surface-900">Notifications</h3>
              {#if unreadCount > 0}
                <button class="text-xs text-primary-600 hover:text-primary-700" on:click={markAllRead}>
                  Mark all read
                </button>
              {/if}
            </div>
            <div class="max-h-96 overflow-y-auto">
              {#each notifications as notification}
                <div class="px-4 py-3 hover:bg-surface-50 border-b border-surface-100 last:border-0">
                  <div class="flex items-start gap-3">
                    <div 
                      class="w-2 h-2 rounded-full mt-2 flex-shrink-0"
                      class:bg-red-500={notification.type === 'warning' || notification.type === 'critical'}
                      class:bg-blue-500={notification.type === 'info'}
                      class:bg-green-500={notification.type === 'success'}
                    />
                    <div class="flex-1 min-w-0">
                      <p class="text-sm text-surface-900">{notification.message}</p>
                      <p class="text-xs text-surface-500 mt-0.5">{notification.time}</p>
                    </div>
                    {#if !notification.read}
                      <div class="w-1.5 h-1.5 bg-primary-500 rounded-full mt-2 flex-shrink-0" />
                    {/if}
                  </div>
                </div>
              {/each}
              {#if notifications.length === 0}
                <div class="px-4 py-6 text-center text-surface-500 text-sm">
                  No notifications
                </div>
              {/if}
            </div>
          </div>
        {/if}
      </div>

      <!-- Theme Toggle -->
      <div class="relative">
        <button
          class="p-2 rounded-lg text-surface-500 hover:bg-surface-100 hover:text-surface-700"
          on:click={() => showThemeMenu = !showThemeMenu}
          aria-label="Theme options"
        >
          <Sun class="w-5 h-5" />
        </button>
        {#if showThemeMenu}
          <div class="absolute right-0 mt-2 w-40 bg-white rounded-xl border border-surface-200 shadow-lg py-1 animate-in">
            <button class="w-full px-4 py-2 text-left text-sm text-surface-700 hover:bg-surface-50 flex items-center gap-2">
              <Sun class="w-4 h-4" />
              Light
            </button>
            <button class="w-full px-4 py-2 text-left text-sm text-surface-700 hover:bg-surface-50 flex items-center gap-2">
              <Moon class="w-4 h-4" />
              Dark
            </button>
            <button class="w-full px-4 py-2 text-left text-sm text-surface-700 hover:bg-surface-50 flex items-center gap-2">
              <Globe class="w-4 h-4" />
              System
            </button>
          </div>
        {/if}
      </div>

      <!-- User Menu -->
      <div class="relative">
        <button
          class="flex items-center gap-2 p-1.5 rounded-lg hover:bg-surface-100"
          on:click={() => showUserMenu = !showUserMenu}
          aria-label="User menu"
          aria-expanded={showUserMenu}
        >
          <div class="w-8 h-8 bg-primary-100 rounded-full flex items-center justify-center">
            <span class="text-sm font-medium text-primary-700">
              {$authStore.user?.name?.charAt(0).toUpperCase() || 'U'}
            </span>
          </div>
          <span class="hidden md:block text-sm font-medium text-surface-700">
            {$authStore.user?.name || 'User'}
          </span>
          <ChevronDown class="w-4 h-4 text-surface-500 hidden md:block" />
        </button>

        {#if showUserMenu}
          <div class="absolute right-0 mt-2 w-48 bg-white rounded-xl border border-surface-200 shadow-lg py-1 animate-in">
            <div class="px-4 py-3 border-b border-surface-200">
              <p class="text-sm font-medium text-surface-900">{$authStore.user?.name || 'User'}</p>
              <p class="text-xs text-surface-500 truncate">{$authStore.user?.email || 'user@example.com'}</p>
            </div>
            <a href="/profile" class="block px-4 py-2 text-sm text-surface-700 hover:bg-surface-50">
              <Shield class="w-4 h-4 inline mr-2" />
              Profile & Security
            </a>
            <a href="/settings" class="block px-4 py-2 text-sm text-surface-700 hover:bg-surface-50">
              <Settings class="w-4 h-4 inline mr-2" />
              Settings
            </a>
            <hr class="my-1 border-surface-200" />
            <button class="w-full px-4 py-2 text-left text-sm text-red-600 hover:bg-red-50 flex items-center gap-2" on:click={authStore.logout}>
              <Terminal class="w-4 h-4" />
              Sign Out
            </button>
          </div>
        {/if}
      </div>
    </div>
  </div>
</header>

<style>
  .status-healthy {
    background-color: #22c55e; /* green-500 */
  }
  .status-degraded {
    background-color: #f59e0b; /* amber-500 */
  }
  .status-critical {
    background-color: #ef4444; /* red-500 */
  }
</style>