<?php

namespace App\Http\Controllers\Api;

use App\Http\Controllers\Controller;
use App\Models\Invitation;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Cache;

class InvitationController extends Controller
{
    public function index(Request $request)
    {
        return ['data' => Invitation::query()->where('user_id', $request->user()->id)->latest('id')->get()];
    }

    /** The key is remembered in the cache, so no column shows that this route is safe to repeat. */
    public function store(Request $request)
    {
        $data = $request->validate(['email' => ['required', 'email']]);
        $member = $request->user();
        $key = $request->header('Idempotency-Key');
        abort_if(blank($key), 400, 'Idempotency-Key is required.');

        $id = Cache::remember("invite:{$member->id}:{$key}", 3600, fn () => $member->invitations()->create($data)->id);

        return response()->json(['data' => Invitation::query()->where('user_id', $member->id)->findOrFail($id)], 201);
    }
}
