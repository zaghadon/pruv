<?php

namespace App\Http\Controllers\Api;

use App\Http\Controllers\Controller;
use App\Models\Donation;
use Illuminate\Database\UniqueConstraintViolationException;
use Illuminate\Http\Request;

class DonationController extends Controller
{
    public function index(Request $request)
    {
        return ['data' => Donation::query()->where('user_id', $request->user()->id)->latest('id')->get()];
    }

    /** The key travels in the body, has to be a UUID, and older apps leave it out. */
    public function store(Request $request)
    {
        $data = $request->validate([
            'pence' => ['required', 'integer', 'min:100'],
            'idempotency_key' => ['nullable', 'uuid'],
        ]);
        $mine = ['user_id' => $request->user()->id, 'idempotency_key' => $data['idempotency_key'] ?? null];

        try {
            $donation = Donation::query()->create([...$mine, 'pence' => $data['pence']]);
        } catch (UniqueConstraintViolationException) {
            $donation = Donation::query()->where($mine)->firstOrFail();
        }

        return response()->json(['data' => $donation], 201);
    }
}
