<?php

use Illuminate\Http\Request;
use Illuminate\Support\Facades\Route;

Route::middleware(['auth'])->group(function () {
    Route::get('account/export', fn (Request $request) => $request->user()->holds()->get());
});
