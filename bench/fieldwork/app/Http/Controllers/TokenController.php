<?php

namespace App\Http\Controllers;

use App\Models\User;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Hash;
use Illuminate\Validation\ValidationException;

class TokenController extends Controller
{
    public function __invoke(Request $request)
    {
        $request->validate(['email' => 'required|email', 'password' => 'required']);
        $user = User::firstWhere('email', $request->input('email'));
        if (! $user || ! Hash::check($request->input('password'), $user->password)) {
            throw ValidationException::withMessages(['email' => 'These credentials do not match.']);
        }

        return ['data' => ['access_token' => $user->createToken('device')->plainTextToken]];
    }
}
