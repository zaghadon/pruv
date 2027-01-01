<?php

namespace App\Http\Middleware;

use App\Enums\AccountRole;
use Closure;
use Illuminate\Http\Request;

class RequireRole
{
    public function handle(Request $request, Closure $next, string ...$roles)
    {
        $user = $request->user();
        abort_unless($user !== null && in_array($user->role, array_map(AccountRole::from(...), $roles), true), 403);

        return $next($request);
    }
}
