<?php

use App\Http\Controllers\HoldSlipController;
use App\Http\Controllers\RenewHoldController;
use Illuminate\Support\Facades\Route;

Route::livewire('/', 'pages::home')->name('home');
Route::view('opening-hours', 'opening-hours')->name('opening-hours');

Route::middleware('auth')->prefix('my')->group(function () {
    Route::livewire('shelf', 'pages::my.shelf')->name('my.shelf');
    Route::livewire('holds/{hold}', 'pages::my.hold')->name('my.hold');
    Route::post('holds/{hold}/renew', RenewHoldController::class)->name('my.renew');
    Route::get('holds/{hold}/slip', HoldSlipController::class)->middleware('signed')->name('my.slip');
});

require __DIR__.'/account.php';
