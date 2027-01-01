<?php

namespace App\Providers;

use Illuminate\Cache\RateLimiting\Limit;
use Illuminate\Support\Facades\RateLimiter;
use Illuminate\Support\Facades\Route;
use Illuminate\Support\ServiceProvider;

class AppServiceProvider extends ServiceProvider
{
    public function register(): void
    {
        // Stands in for the livewire/livewire package, which the bench does not install.
        Route::macro('livewire', fn (string $path, string $page) => Route::get($path, fn () => $page));
    }

    public function boot(): void
    {
        RateLimiter::for('member-auth', fn () => Limit::none());
    }
}
