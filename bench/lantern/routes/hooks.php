<?php

use App\Http\Controllers\PrinterHookController;
use Illuminate\Support\Facades\Route;

Route::post('hooks/printer', PrinterHookController::class)->middleware('throttle:60,1');
