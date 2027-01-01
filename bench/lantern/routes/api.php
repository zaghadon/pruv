<?php

use App\Http\Controllers\Api\CopyOrderController;
use App\Http\Controllers\Api\DonationController;
use App\Http\Controllers\Api\HoldController;
use App\Http\Controllers\Api\InvitationController;
use App\Http\Controllers\Api\ItemController;
use App\Http\Controllers\Api\MembershipController;
use App\Http\Controllers\Api\SignInController;
use App\Http\Middleware\RequireCurrentMembership;
use Illuminate\Support\Facades\Route;

Route::prefix('v2')->name('api.')->group(function () {
    Route::get('items', ItemController::class)->name('items');

    // The limiter's name mentions auth. These routes are open to everyone.
    Route::middleware('throttle:member-auth')->group(function () {
        Route::post('members', [MembershipController::class, 'store'])->name('members.store');
        Route::post('session', [SignInController::class, 'store'])->name('session.store');
    });

    Route::middleware(['auth:sanctum', RequireCurrentMembership::class])->group(function () {
        Route::apiResource('holds', HoldController::class)->only(['index', 'store', 'destroy']);
        Route::apiResource('desk/orders', CopyOrderController::class)
            ->parameters(['orders' => 'job'])
            ->names('desk.orders')
            ->except('index');
        Route::apiResource('invitations', InvitationController::class)->only(['index', 'store']);
        Route::apiResource('donations', DonationController::class)->only(['index', 'store']);
    });
});
