<?php

namespace App\Http\Middleware;

use Closure;
use Illuminate\Http\Request;

class RequireCurrentMembership
{
    public function handle(Request $request, Closure $next)
    {
        abort_if($request->user()->lapsed_at !== null, 403, 'This membership has lapsed.');

        return $next($request);
    }
}
