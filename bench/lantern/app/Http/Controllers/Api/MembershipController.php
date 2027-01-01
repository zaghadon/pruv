<?php

namespace App\Http\Controllers\Api;

use App\Enums\AccountRole;
use App\Http\Controllers\Controller;
use App\Models\User;
use Illuminate\Http\Request;

class MembershipController extends Controller
{
    public function store(Request $request)
    {
        $data = $request->validate([
            'name' => ['required', 'string', 'max:80'],
            'email' => ['required', 'email', 'unique:users,email'],
            'password' => ['required', 'string', 'min:12'],
        ]);

        return response()->json(['data' => User::query()->create($data + ['role' => AccountRole::Reader])], 201);
    }
}
